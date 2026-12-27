//! Alerts the server fires itself (migration 0053): the next time each alert of an event goes off,
//! per account that sees the event, for the alert worker of the JMAP crate, which pushes a
//! CalendarAlert or sends a mail then (draft-ietf-jmap-calendars, section 6).
//!
//! Working out when an alert goes off needs the event as the account sees it (JSCalendar, its own
//! per-user alerts and default alerts), which this crate does not read; so writes only mark the
//! pairs of account and event whose alerts may have changed, and the worker plans them.

use rusqlite::{Connection, params};
use tokio::sync::broadcast;

use crate::{Result, Store, now};

/// An alert that went off, for push.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CalendarAlertFired {
    pub account_id: i64,
    pub event_id: i64,
    pub uid: String,
    pub recurrence_id: Option<String>,
    pub alert_id: String,
}

/// When one alert of an event goes off next for an account.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlannedAlert {
    pub alert_id: String,
    pub recurrence_id: Option<String>,
    pub fire_at: i64,
    /// `display` or `email`.
    pub action: String,
}

/// An alert that is due.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DueAlert {
    pub account_id: i64,
    pub event_id: i64,
    pub alert: PlannedAlert,
}

/// An event whose alerts are to be worked out again for an account.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AlertMark {
    pub account_id: i64,
    pub event_id: i64,
    /// Counts the changes and failed turns since the mark was set.
    pub changed: i64,
    /// Alerts up to then are settled; 0 when that is not known.
    pub marked_at: i64,
}

/// Marks the alerts of an event to be worked out again for these accounts.
pub(crate) fn mark(conn: &Connection, accounts: &[i64], resource_id: i64) -> Result<()> {
    let mut stmt = conn.prepare_cached(
        "INSERT INTO calendar_alerts_dirty (account_id, resource_id, marked_at) VALUES (?1, ?2, ?3)
         ON CONFLICT DO UPDATE SET changed = changed + 1",
    )?;
    let now = now();
    for account in accounts {
        stmt.execute(params![account, resource_id, now])?;
    }
    Ok(())
}

/// Marks every event of a calendar for one account, as when its default alerts change.
pub(crate) fn mark_collection(conn: &Connection, account_id: i64, collection_id: i64) -> Result<()> {
    conn.execute(
        "INSERT INTO calendar_alerts_dirty (account_id, resource_id, marked_at)
         SELECT ?1, id, ?3 FROM dav_resources WHERE collection_id = ?2 AND component = 'VEVENT'
         ON CONFLICT DO UPDATE SET changed = changed + 1",
        params![account_id, collection_id, now()],
    )?;
    Ok(())
}

impl Store {
    /// Follows the alerts that go off, for push.
    pub fn subscribe_calendar_alerts(&self) -> broadcast::Receiver<CalendarAlertFired> {
        self.inner.calendar_alerts.subscribe()
    }

    /// Tells push listeners about an alert that went off.
    pub fn announce_calendar_alert(&self, alert: CalendarAlertFired) {
        // Nobody listening is fine.
        let _ = self.inner.calendar_alerts.send(alert);
    }

    /// Events whose alerts are to be worked out again, at most `limit`, those that failed last.
    pub async fn calendar_alerts_to_plan(&self, limit: usize) -> Result<Vec<AlertMark>> {
        self.read(move |conn| {
            let mut stmt =
                conn.prepare("SELECT account_id, resource_id, changed, marked_at FROM calendar_alerts_dirty ORDER BY changed LIMIT ?1")?;
            let rows = stmt.query_map([limit as i64], |row| {
                Ok(AlertMark {
                    account_id: row.get(0)?,
                    event_id: row.get(1)?,
                    changed: row.get(2)?,
                    marked_at: row.get(3)?,
                })
            })?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        })
        .await
    }

    /// Replaces the planned alerts of an event for an account after `after` (`None` keeps them), and
    /// takes its mark unless the event changed again. Those up to `after` stay: they go off in this
    /// turn of the worker.
    pub async fn plan_calendar_alerts(
        &self,
        mark: AlertMark,
        after: i64,
        alerts: Option<Vec<PlannedAlert>>,
    ) -> Result<()> {
        let AlertMark { account_id, event_id, changed, .. } = mark;
        self.write(move |tx| {
            tx.execute(
                "DELETE FROM calendar_alerts_dirty WHERE account_id = ?1 AND resource_id = ?2 AND changed = ?3",
                params![account_id, event_id, changed],
            )?;
            let Some(alerts) = alerts else { return Ok(()) };
            tx.execute(
                "DELETE FROM calendar_alerts WHERE account_id = ?1 AND resource_id = ?2 AND fire_at > ?3",
                params![account_id, event_id, after],
            )?;
            let exists: bool =
                tx.query_row("SELECT EXISTS (SELECT 1 FROM dav_resources WHERE id = ?1)", [event_id], |row| row.get(0))?;
            if !exists {
                return Ok(());
            }
            let mut stmt = tx.prepare(
                "INSERT OR REPLACE INTO calendar_alerts (account_id, resource_id, alert_id, recurrence_id, fire_at, action)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            )?;
            for alert in alerts {
                stmt.execute(params![
                    account_id,
                    event_id,
                    alert.alert_id,
                    alert.recurrence_id,
                    alert.fire_at,
                    alert.action
                ])?;
            }
            Ok(())
        })
        .await
    }

    /// Notes that the alerts of an event could not be worked out: others go first on the next turn.
    pub async fn calendar_alerts_failed(&self, mark: AlertMark) -> Result<()> {
        self.write(move |tx| {
            tx.execute(
                "UPDATE calendar_alerts_dirty SET changed = changed + 1 WHERE account_id = ?1 AND resource_id = ?2",
                [mark.account_id, mark.event_id],
            )?;
            Ok(())
        })
        .await
    }

    /// Alerts due at `now`, earliest first, at most `limit`.
    pub async fn due_calendar_alerts(&self, now: i64, limit: usize) -> Result<Vec<DueAlert>> {
        self.read(move |conn| {
            let mut stmt = conn.prepare(
                "SELECT account_id, resource_id, alert_id, recurrence_id, fire_at, action FROM calendar_alerts
                 WHERE fire_at <= ?1 ORDER BY fire_at LIMIT ?2",
            )?;
            let rows = stmt.query_map(params![now, limit as i64], |row| {
                Ok(DueAlert {
                    account_id: row.get(0)?,
                    event_id: row.get(1)?,
                    alert: PlannedAlert {
                        alert_id: row.get(2)?,
                        recurrence_id: row.get(3)?,
                        fire_at: row.get(4)?,
                        action: row.get(5)?,
                    },
                })
            })?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        })
        .await
    }

    /// Notes that an alert went off: it goes, and the event is planned again from its time on.
    pub async fn calendar_alert_fired(&self, due: DueAlert) -> Result<()> {
        self.write(move |tx| {
            tx.execute(
                "DELETE FROM calendar_alerts WHERE account_id = ?1 AND resource_id = ?2 AND alert_id = ?3 AND fire_at = ?4",
                params![due.account_id, due.event_id, due.alert.alert_id, due.alert.fire_at],
            )?;
            tx.execute(
                "INSERT INTO calendar_alerts_dirty (account_id, resource_id, marked_at)
                 SELECT ?1, ?2, ?3 WHERE EXISTS (SELECT 1 FROM dav_resources WHERE id = ?2)
                 ON CONFLICT DO UPDATE SET changed = changed + 1, marked_at = max(marked_at, excluded.marked_at)",
                params![due.account_id, due.event_id, due.alert.fire_at],
            )?;
            Ok(())
        })
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::store;
    use crate::{DavKind, DavPrecondition, DavWrite, NewAccount, NewDavCollection, Role};

    fn alert(fire_at: i64) -> PlannedAlert {
        PlannedAlert { alert_id: "a".into(), recurrence_id: None, fire_at, action: "display".into() }
    }

    #[tokio::test]
    async fn a_mark_survives_changes_and_failures_while_it_is_planned() {
        let (store, _dir) = store().await;
        store.create_domain("example.org").await.unwrap();
        let account = NewAccount {
            address: "mini@example.org".into(),
            display_name: String::new(),
            password: None,
            role: Role::User,
            quota_bytes: 0,
            protocols: None,
        };
        let account = store.create_account(account).await.unwrap().id;
        let calendar = NewDavCollection::default_calendar("K");
        let calendar = store.dav_collections(account, DavKind::Calendar, calendar).await.unwrap()[0].id;
        let write = DavWrite {
            name: "a.ics".into(),
            content: "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:a\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n".into(),
            uid: "a".into(),
            component: "VEVENT".into(),
            starts_at: None,
            ends_at: None,
        };
        let before = now();
        store.dav_put(account, calendar, write, DavPrecondition::default()).await.unwrap();
        let event = store.calendar_events(account, None).await.unwrap()[0].id;
        let mark = store.calendar_alerts_to_plan(9).await.unwrap()[0];
        assert!((before - 5..=now()).contains(&mark.marked_at));
        // The event changes while its alerts are worked out: the mark stays for another turn.
        store.write(move |tx| super::mark(tx, &[account], event)).await.unwrap();
        store.plan_calendar_alerts(mark, before, Some(vec![alert(before + 60)])).await.unwrap();
        let again = store.calendar_alerts_to_plan(9).await.unwrap()[0];
        assert_eq!((again.changed, again.marked_at), (mark.changed + 1, mark.marked_at));
        store.calendar_alerts_failed(again).await.unwrap();
        let again = store.calendar_alerts_to_plan(9).await.unwrap()[0];
        assert_eq!(store.due_calendar_alerts(before + 60, 9).await.unwrap().len(), 1, "a failure keeps the alerts");
        store.plan_calendar_alerts(again, before, None).await.unwrap();
        assert!(store.calendar_alerts_to_plan(9).await.unwrap().is_empty());
        // One that went off is settled up to its own time, not up to when the worker came round.
        let due = store.due_calendar_alerts(before + 90, 9).await.unwrap().remove(0);
        store.calendar_alert_fired(due).await.unwrap();
        assert_eq!(store.calendar_alerts_to_plan(9).await.unwrap()[0].marked_at, before + 60);
    }
}
