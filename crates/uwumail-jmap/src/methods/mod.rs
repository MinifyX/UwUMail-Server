//! Method implementations and the helpers they share.

mod address_book;
pub mod assist;
mod backup_email;
mod birthdays;
mod calendar;
mod calendar_event;
mod calendar_notification;
mod contact_card;
mod contact_entry;
mod copy;
mod email;
mod identity;
pub(crate) mod image_text;
mod mailbox;
mod masked;
pub(crate) mod mcp_approval;
pub(crate) mod news;
mod principal;
mod prm_channels;
pub mod profile;
mod push_subscription;
mod query_changes;
mod receipt;
mod senders;
mod settings;
mod shipment;
mod sieve;
pub mod signatures;
mod snippet;
mod space;
pub(crate) mod spam_admin;
mod submission;
mod suggest;
mod thread;
pub(crate) mod unsubscribe;
mod uwudocs;
mod vacation;
mod verification;

use std::collections::HashMap;

use serde_json::{Map, Value, json};
use uwumail_store::{Account, Changes};

use crate::api::requires;
use crate::error::{MethodError, MethodResult};
use crate::session::{
    ASSIST, AVAILABILITY, BACKUPS, BIRTHDAYS, CALENDARS, CALENDARS_PARSE, CONTACTS, CORE, IMAGETEXT, MAIL, MASKED, MCP,
    NEWS, PRM, PRMCHANNELS, PROFILE, RECEIPTS, SENDERS, SETTINGS, SHIPMENTS, SIEVE, SIGNATURES, SPACE, SPAMADMIN,
    SUBMISSION, SUGGEST, UNSUBSCRIBE, UWUDOCS, VACATION, VERIFICATION, WEBMAIL, WEBPUSH_VAPID, WEBSOCKET,
};
use crate::sharing::{self, PRINCIPALS, SharedView};
use crate::{Inner, MAX_OBJECTS_IN_GET, MAX_OBJECTS_IN_SET, ids};

pub const KNOWN_CAPABILITIES: &[&str] = &[
    CORE,
    MAIL,
    SUBMISSION,
    VACATION,
    SENDERS,
    SPAMADMIN,
    SETTINGS,
    SIEVE,
    WEBMAIL,
    CALENDARS,
    AVAILABILITY,
    CALENDARS_PARSE,
    CONTACTS,
    WEBSOCKET,
    SUGGEST,
    PRINCIPALS,
    MASKED,
    WEBPUSH_VAPID,
    UNSUBSCRIBE,
    PROFILE,
    IMAGETEXT,
    BIRTHDAYS,
    ASSIST,
    BACKUPS,
    SIGNATURES,
    VERIFICATION,
    SHIPMENTS,
    RECEIPTS,
    PRM,
    PRMCHANNELS,
    MCP,
    NEWS,
    UWUDOCS,
    SPACE,
];

pub(crate) use calendar_event::event_for_alerts;
pub(crate) use receipt::visible as visible_receipts;
pub(crate) use shipment::allowed as allowed_shipments;

/// The data types of calendars and address books: only for credentials with the `dav` scope.
pub(crate) const DAV_TYPES: &[&str] = &[
    "Calendar",
    "CalendarEvent",
    "CalendarEventNotification",
    "ParticipantIdentity",
    "AddressBook",
    "ContactCard",
    "Birthdays",
    "ContactEntry",
    "PrmChannel",
    "PrmHandle",
    "PrmMessage",
    "PrmSignal",
    "PrmSuggestion",
    "PrmPhotoSource",
    "PrmPhotoPerson",
    "Prm",
    "SpaceNote",
    "Journal",
    "SpaceTask",
    "Space",
];

/// The most suggestions one `AddressSuggestion/query` returns.
pub const MAX_SUGGESTIONS: usize = suggest::MAX_LIMIT;
/// The most birthdays one `Birthdays/import` moves.
pub const MAX_BIRTHDAY_IMPORT: usize = birthdays::MAX_IMPORT;

/// One or more `(method name, arguments)` responses for a call.
pub type Outputs = Vec<(String, Value)>;

pub struct Ctx<'a> {
    pub jmap: &'a Inner,
    pub account: Account,
    pub using: Vec<String>,
    pub created_ids: HashMap<String, String>,
    /// When the request began: work that has to be bounded per request (expanding calendar
    /// recurrences) counts from here, across all its method calls.
    pub started: std::time::Instant,
    /// Set while a call works in someone else's account shared with the logged-in one: then
    /// `account` is the owner's, and this says what may be seen and done (docs/sharing.md).
    pub shared: Option<SharedView>,
    /// The credential the request logged in with, for push subscriptions (RFC 8620, 7.2).
    pub credential: Option<String>,
    /// Whether that credential may reach calendars and address books: an app password or OAuth app
    /// with the `dav` scope, the account password or the webmail. One limited to `mail` gets
    /// neither, over JMAP as over CalDAV and CardDAV.
    pub may_use_dav: bool,
    /// Whether that credential may do nothing but manage masked addresses: an OAuth app with the
    /// `maskedemail` scope and without `mail`. Only [`MASKED_ONLY_METHODS`] answer it.
    pub masked_only: bool,
    /// Where the request came from, for the change log.
    pub client_ip: Option<std::net::IpAddr>,
}

/// What an app allowed masked addresses only may call (docs/jmap-masked-email.md).
pub const MASKED_ONLY_METHODS: &[&str] = &["Core/echo", "MaskedEmail/get", "MaskedEmail/set", "MaskedEmail/changes"];

impl<'a> Ctx<'a> {
    pub fn new(jmap: &'a Inner, account: Account, using: Vec<String>, created_ids: HashMap<String, String>) -> Ctx<'a> {
        Ctx {
            jmap,
            account,
            using,
            created_ids,
            started: std::time::Instant::now(),
            shared: None,
            credential: None,
            may_use_dav: true,
            masked_only: false,
            client_ip: None,
        }
    }

    pub fn account_id(&self) -> String {
        ids::account(self.account.id)
    }

    /// Checks `accountId`; this server has exactly one account per login.
    pub fn check_account(&self, args: &Value) -> MethodResult<()> {
        match args.get("accountId").and_then(Value::as_str) {
            Some(id) if id == self.account_id() => Ok(()),
            Some(_) => Err(MethodError::kind("accountNotFound")),
            None => Err(MethodError::invalid_arguments("accountId is required")),
        }
    }

    /// Resolves `#creationId` references to ids created earlier in this request.
    pub fn resolve<'s>(&'s self, value: &'s str) -> Option<&'s str> {
        match value.strip_prefix('#') {
            Some(creation_id) => self.created_ids.get(creation_id).map(String::as_str),
            None => Some(value),
        }
    }

    /// The account behind an account id this login may read, for /copy: its own, or one that
    /// shares mailboxes with it, then with what may be seen there.
    pub async fn readable_account(&self, id: &str) -> MethodResult<Option<(i64, Option<SharedView>)>> {
        let Some(account) = ids::parse('a', id) else {
            return Ok(None);
        };
        let me = match &self.shared {
            Some(view) => view.me.clone(),
            None => self.account.clone(),
        };
        if account == me.id {
            return Ok(Some((account, None)));
        }
        let rights = sharing::shared_rights(&self.jmap.store, me.id, account).await?;
        Ok((!rights.is_empty()).then_some((account, Some(SharedView { me, rights }))))
    }

    /// Runs a method call as the logged-in account, also while this call works in someone else's
    /// account; the call may name any account the login may use.
    pub async fn dispatch_as_login(&mut self, name: &str, args: Value) -> MethodResult<Outputs> {
        let saved = self.shared.take().map(|view| (std::mem::replace(&mut self.account, view.me), view.rights));
        let result = Box::pin(dispatch(self, name, args)).await;
        if let Some((owner, rights)) = saved {
            let me = std::mem::replace(&mut self.account, owner);
            self.shared = Some(SharedView { me, rights });
        }
        result
    }

    pub fn parse_id(&self, prefix: char, value: &str) -> Option<i64> {
        self.resolve(value).and_then(|id| ids::parse(prefix, id))
    }

    /// The account's state. In someone else's shared account, it moves only with changes to the
    /// mailboxes shared with the caller and what they hold (docs/sharing.md).
    pub async fn state(&self) -> MethodResult<String> {
        if let Some(view) = &self.shared {
            return Ok(self.jmap.store.shared_state(self.account.id, view.visible_ids()).await?.to_string());
        }
        Ok(self.jmap.store.account_modseq(self.account.id).await?.to_string())
    }

    /// The account's changes of one kind after `since`; in someone else's shared account, only
    /// those the caller may hear of.
    pub async fn kind_changes(&self, kind: &str, since: i64, max_changes: usize) -> uwumail_store::Result<Changes> {
        match &self.shared {
            Some(view) => {
                self.jmap.store.shared_changes(self.account.id, kind, since, max_changes, view.visible_ids()).await
            }
            None => self.jmap.store.changes(self.account.id, kind, since, max_changes).await,
        }
    }
}

pub async fn dispatch(ctx: &mut Ctx<'_>, name: &str, args: Value) -> MethodResult<Outputs> {
    // An app allowed masked addresses only gets nothing else, in no account.
    if ctx.masked_only && !MASKED_ONLY_METHODS.contains(&name) {
        return Err(MethodError::new(
            "forbidden",
            "this app sign-in may only manage masked addresses (scope maskedemail)",
        ));
    }
    // Calendars and address books need a credential allowed them (the `dav` scope), whichever
    // account the call is for.
    if !ctx.may_use_dav && DAV_TYPES.contains(&name.split('/').next().unwrap_or_default()) {
        return Err(MethodError::new(
            "forbidden",
            "this app password or app sign-in is not allowed calendars and contacts (scope dav)",
        ));
    }
    // A call for someone else's account shared with this one runs in that account. An app
    // allowed masked addresses only does not even learn which accounts are shared.
    if !ctx.masked_only && sharing::enter(ctx, name, &args).await? {
        let result = Box::pin(dispatch(ctx, name, args)).await;
        sharing::leave(ctx);
        return result;
    }
    let capability = match name.split('/').next().unwrap_or_default() {
        "Principal" if name == "Principal/getAvailability" => AVAILABILITY,
        "CalendarEvent" if name == "CalendarEvent/parse" => CALENDARS_PARSE,
        _ if name == "Email/unsubscribe" => UNSUBSCRIBE,
        _ if name == "Email/imageText" => IMAGETEXT,
        "Principal" => PRINCIPALS,
        "Core" | "PushSubscription" => CORE,
        "Mailbox" | "Email" | "Thread" | "SearchSnippet" => MAIL,
        "Identity" | "EmailSubmission" => SUBMISSION,
        "VacationResponse" => VACATION,
        "SenderList" => SENDERS,
        "SpamRule" | "SpamSettings" => SPAMADMIN,
        "UserSettings" => SETTINGS,
        "Calendar" | "CalendarEvent" | "CalendarEventNotification" | "ParticipantIdentity" => CALENDARS,
        "AddressBook" | "ContactCard" => CONTACTS,
        "SieveScript" => SIEVE,
        "AddressSuggestion" => SUGGEST,
        "MaskedEmail" => MASKED,
        "ProfilePicture" => PROFILE,
        "SignatureSettings" => SIGNATURES,
        "VerificationCode" => VERIFICATION,
        "Shipment" => SHIPMENTS,
        "Receipt" => RECEIPTS,
        "NewsSource" | "NewsCollection" | "NewsItem" | "NewsOpml" => NEWS,
        "ContactEntry" => PRM,
        "PrmChannel" | "PrmHandle" | "PrmMessage" | "PrmSignal" | "PrmSuggestion" | "PrmPhotoSource"
        | "PrmPhotoPerson" | "Prm" => PRMCHANNELS,
        "McpApproval" => MCP,
        "Birthdays" => BIRTHDAYS,
        "Assist" | "AssistProvider" | "AssistSettings" | "AssistLabel" => ASSIST,
        "BackupEmail" => BACKUPS,
        "UwUDocs" => UWUDOCS,
        "SpaceNote" | "Journal" | "SpaceTask" | "Space" => SPACE,
        _ => return Err(MethodError::kind("unknownMethod")),
    };
    if !requires(capability, &ctx.using) {
        return Err(MethodError::new("unknownMethod", format!("add {capability} to `using` to call {name}")));
    }
    // Push subscriptions belong to the login, not to an account (RFC 8620, 7.2.1).
    if name != "Core/echo" && !name.starts_with("PushSubscription/") {
        ctx.check_account(&args)?;
    }
    // Parcels switched off, by the admin or for the account: as if the account had none.
    // Receipts go with them (docs/jmap-receipts.md).
    if (capability == SHIPMENTS || capability == RECEIPTS) && !ctx.jmap.store.shipments_enabled(ctx.account.id).await? {
        return Err(MethodError::new("accountNotSupportedByMethod", "shipments are switched off for this account"));
    }
    if capability == SPAMADMIN {
        spam_admin::check_admin(ctx)?;
    }
    // Private notes on contacts live in the address books: off with CardDAV, like ContactCard.
    if capability == PRM || capability == PRMCHANNELS {
        address_book::check_enabled(ctx)?;
    }
    // Tasks live in a calendar: Space goes with CalDAV (docs/jmap-space.md).
    if capability == SPACE {
        calendar::check_enabled(ctx)?;
    }
    // News switched off by the admin: as if the server had none (docs/news.md).
    if capability == NEWS && !crate::session::news_on(&ctx.jmap.store, &ctx.account) {
        return Err(MethodError::new("accountNotSupportedByMethod", "News is switched off on this server"));
    }
    let can = query_changes::can_calculate(name);
    let outputs = call(ctx, name, args).await?;
    // Every /query says whether its /queryChanges can answer.
    if name.ends_with("/query") {
        return Ok(outputs
            .into_iter()
            .map(|(method, mut output)| {
                if method == name && output.get("canCalculateChanges").is_some() {
                    output["canCalculateChanges"] = Value::Bool(can);
                }
                (method, output)
            })
            .collect());
    }
    Ok(outputs)
}

async fn call(ctx: &mut Ctx<'_>, name: &str, args: Value) -> MethodResult<Outputs> {
    let single = |value: Value| Ok(vec![(name.to_owned(), value)]);
    match name {
        "Core/echo" => single(args),
        "PushSubscription/get" => single(push_subscription::get(ctx, &args).await?),
        "PushSubscription/set" => single(push_subscription::set(ctx, &args).await?),
        "Mailbox/get" => single(mailbox::get(ctx, &args).await?),
        "Mailbox/changes" => single(changes(ctx, &args, "Mailbox", 'm').await?),
        "Mailbox/query" => single(mailbox::query(ctx, &args).await?),
        "Mailbox/queryChanges"
        | "Email/queryChanges"
        | "EmailSubmission/queryChanges"
        | "SieveScript/queryChanges"
        | "ContactCard/queryChanges"
        | "CalendarEvent/queryChanges"
        | "CalendarEventNotification/queryChanges" => single(query_changes::query_changes(ctx, name, &args).await?),
        "Email/copy" => copy::copy(ctx, &args).await,
        "Mailbox/set" => single(mailbox::set(ctx, &args).await?),
        "Thread/get" => single(thread::get(ctx, &args).await?),
        "Thread/changes" => single(changes(ctx, &args, "Thread", 't').await?),
        "Email/get" => single(email::get(ctx, &args).await?),
        "Email/changes" => single(changes(ctx, &args, "Email", 'e').await?),
        "Email/query" => single(email::query(ctx, &args).await?),
        "Email/set" => single(email::set(ctx, &args).await?),
        "Email/import" => single(email::import(ctx, &args).await?),
        "Email/parse" => single(email::parse(ctx, &args).await?),
        "Email/unsubscribe" => single(unsubscribe::unsubscribe(ctx, &args).await?),
        "Email/imageText" => single(image_text::image_text(ctx, &args).await?),
        "VerificationCode/query" => single(verification::query(ctx, &args).await?),
        "ContactEntry/get" => single(contact_entry::get(ctx, &args).await?),
        "ContactEntry/changes" => single(contact_entry::changes(ctx, &args).await?),
        "ContactEntry/query" => single(contact_entry::query(ctx, &args).await?),
        "ContactEntry/queryChanges" => Err(MethodError::kind("cannotCalculateChanges")),
        "ContactEntry/set" => single(contact_entry::set(ctx, &args).await?),
        "PrmChannel/get" => single(prm_channels::channel_get(ctx, &args).await?),
        "PrmChannel/changes" => single(changes(ctx, &args, uwumail_store::prm2::CHANNEL_TYPE, "pc").await?),
        "PrmChannel/set" => single(prm_channels::channel_set(ctx, &args).await?),
        "PrmHandle/get" => single(prm_channels::handle_get(ctx, &args).await?),
        "PrmHandle/changes" => single(changes(ctx, &args, uwumail_store::prm2::HANDLE_TYPE, "ph").await?),
        "PrmHandle/query" => single(prm_channels::handle_query(ctx, &args).await?),
        "PrmHandle/queryChanges"
        | "PrmMessage/queryChanges"
        | "PrmSuggestion/queryChanges"
        | "PrmPhotoPerson/queryChanges" => Err(MethodError::kind("cannotCalculateChanges")),
        "PrmHandle/set" => single(prm_channels::handle_set(ctx, &args).await?),
        "PrmMessage/get" => single(prm_channels::message_get(ctx, &args).await?),
        "PrmMessage/changes" => single(changes(ctx, &args, uwumail_store::prm2::MESSAGE_TYPE, "pm").await?),
        "PrmMessage/query" => single(prm_channels::message_query(ctx, &args).await?),
        "PrmSignal/query" => single(prm_channels::signal_query(ctx, &args).await?),
        "Prm/checkIn" => single(prm_channels::check_in(ctx, &args).await?),
        "Prm/importChat" => single(prm_channels::import_chat(ctx, &args).await?),
        "Prm/callLog" => single(prm_channels::call_log(ctx, &args).await?),
        "PrmSuggestion/get" => single(prm_channels::suggestion_get(ctx, &args).await?),
        "PrmSuggestion/changes" => single(changes(ctx, &args, uwumail_store::prm2::SUGGESTION_TYPE, "ps").await?),
        "PrmSuggestion/query" => single(prm_channels::suggestion_query(ctx, &args).await?),
        "PrmSuggestion/set" => single(prm_channels::suggestion_set(ctx, &args).await?),
        "PrmPhotoSource/get" => single(prm_channels::photo_source_get(ctx, &args).await?),
        "PrmPhotoSource/changes" => single(changes(ctx, &args, uwumail_store::prm2::PHOTO_SOURCE_TYPE, "pp").await?),
        "PrmPhotoSource/set" => single(prm_channels::photo_source_set(ctx, &args).await?),
        "PrmPhotoSource/test" => single(prm_channels::photo_source_test(ctx, &args).await?),
        "PrmPhotoPerson/get" => single(prm_channels::photo_person_get(ctx, &args).await?),
        "PrmPhotoPerson/changes" => single(changes(ctx, &args, uwumail_store::prm2::PHOTO_PERSON_TYPE, "pf").await?),
        "PrmPhotoPerson/query" => single(prm_channels::photo_person_query(ctx, &args).await?),
        "PrmPhotoPerson/set" => single(prm_channels::photo_person_set(ctx, &args).await?),
        "Prm/capture" => single(prm_channels::capture(ctx, &args).await?),
        "Prm/summarize" => single(prm_channels::summarize(ctx, &args).await?),
        "McpApproval/get" => single(mcp_approval::get(ctx, &args).await?),
        "McpApproval/changes" => single(changes(ctx, &args, "McpApproval", 'q').await?),
        "McpApproval/query" => single(mcp_approval::query(ctx, &args).await?),
        "McpApproval/queryChanges" => Err(MethodError::kind("cannotCalculateChanges")),
        "McpApproval/set" => single(mcp_approval::set(ctx, &args).await?),
        "Shipment/get" => single(shipment::get(ctx, &args).await?),
        "Shipment/changes" => single(changes(ctx, &args, "Shipment", 's').await?),
        "Shipment/query" => single(shipment::query(ctx, &args).await?),
        "Shipment/queryChanges" => Err(MethodError::kind("cannotCalculateChanges")),
        "Shipment/set" => single(shipment::set(ctx, &args).await?),
        "Shipment/rescan" => single(shipment::rescan(ctx, &args).await?),
        "Shipment/ignored" => single(shipment::ignored(ctx, &args).await?),
        "Shipment/learned" => single(shipment::learned(ctx, &args).await?),
        "Shipment/fromEmail" => single(shipment::from_email(ctx, &args).await?),
        "Shipment/refresh" => single(shipment::refresh(ctx, &args).await?),
        "Receipt/get" => single(receipt::get(ctx, &args).await?),
        "Receipt/changes" => single(changes(ctx, &args, "Receipt", 'r').await?),
        "Receipt/query" => single(receipt::query(ctx, &args).await?),
        "Receipt/queryChanges" => Err(MethodError::kind("cannotCalculateChanges")),
        "Receipt/set" => single(receipt::set(ctx, &args).await?),
        "Receipt/export" => single(receipt::export(ctx, &args).await?),
        "UwUDocs/get" => single(uwudocs::get(ctx, &args).await?),
        "UwUDocs/set" => single(uwudocs::set(ctx, &args).await?),
        "UwUDocs/send" => single(uwudocs::send(ctx, &args).await?),
        "UwUDocs/filed" => single(uwudocs::filed(ctx, &args).await?),
        "NewsSource/get" => single(news::source_get(ctx, &args).await?),
        "NewsSource/changes" => single(changes(ctx, &args, "NewsSource", "ns").await?),
        "NewsSource/set" => single(news::source_set(ctx, &args).await?),
        "NewsSource/discover" => single(news::discover(ctx, &args).await?),
        "NewsSource/suggest" => single(news::suggest(ctx, &args).await?),
        "NewsCollection/get" => single(news::collection_get(ctx, &args).await?),
        "NewsCollection/changes" => single(changes(ctx, &args, "NewsCollection", "nc").await?),
        "NewsCollection/set" => single(news::collection_set(ctx, &args).await?),
        "NewsItem/get" => single(news::item_get(ctx, &args).await?),
        "NewsItem/changes" => single(changes(ctx, &args, "NewsItem", "ni").await?),
        "NewsItem/query" => single(news::item_query(ctx, &args).await?),
        "NewsItem/queryChanges" => single(query_changes::query_changes(ctx, name, &args).await?),
        "NewsItem/set" => single(news::item_set(ctx, &args).await?),
        "NewsItem/markAllRead" => single(news::mark_all_read(ctx, &args).await?),
        "NewsOpml/import" => single(news::opml_import(ctx, &args).await?),
        "NewsOpml/export" => single(news::opml_export(ctx, &args).await?),
        "SearchSnippet/get" => single(snippet::get(ctx, &args).await?),
        "Identity/get" => single(identity::get(ctx, &args).await?),
        "Identity/changes" => single(changes(ctx, &args, "Identity", 'i').await?),
        "Identity/set" => single(identity::set(ctx, &args).await?),
        "EmailSubmission/get" => single(submission::get(ctx, &args).await?),
        "EmailSubmission/changes" => single(changes(ctx, &args, "EmailSubmission", 's').await?),
        "EmailSubmission/query" => single(submission::query(ctx, &args).await?),
        "EmailSubmission/set" => submission::set(ctx, &args).await,
        "VacationResponse/get" => single(vacation::get(ctx, &args).await?),
        "VacationResponse/set" => single(vacation::set(ctx, &args).await?),
        "SenderList/get" => single(senders::get(ctx, &args).await?),
        "SenderList/set" => single(senders::set(ctx, &args).await?),
        "SenderList/findings" => single(senders::findings(ctx, &args).await?),
        "SenderList/check" => single(senders::check(ctx, &args).await?),
        "SpamRule/get" => single(spam_admin::get(ctx, &args).await?),
        "SpamRule/query" => single(spam_admin::query(ctx, &args).await?),
        "SpamRule/set" => single(spam_admin::set(ctx, &args).await?),
        "SpamRule/findings" => single(spam_admin::findings(ctx, &args).await?),
        "SpamRule/check" => single(spam_admin::check(ctx, &args).await?),
        "SpamSettings/get" => single(spam_admin::settings_get(ctx, &args).await?),
        "SpamSettings/set" => single(spam_admin::settings_set(ctx, &args).await?),
        "UserSettings/get" => single(settings::get(ctx, &args).await?),
        "UserSettings/set" => single(settings::set(ctx, &args).await?),
        "UserSettings/applyPreset" => single(settings::apply_preset(ctx, &args).await?),
        "Birthdays/scan" => single(birthdays::scan(ctx, &args).await?),
        "Birthdays/import" => single(birthdays::import(ctx, &args).await?),
        "Calendar/get" => single(calendar::get(ctx, &args).await?),
        "Calendar/changes" => {
            calendar::check_enabled(ctx)?;
            single(changes(ctx, &args, "Calendar", 'c').await?)
        }
        "Calendar/set" => single(calendar::set(ctx, &args).await?),
        "CalendarEvent/get" => single(calendar_event::get(ctx, &args).await?),
        "CalendarEvent/changes" => {
            calendar::check_enabled(ctx)?;
            single(changes(ctx, &args, "CalendarEvent", 'v').await?)
        }
        "CalendarEvent/set" => single(calendar_event::set(ctx, &args).await?),
        "CalendarEvent/query" => single(calendar_event::query(ctx, &args).await?),
        "CalendarEvent/parse" => single(calendar_event::parse(ctx, &args).await?),
        "CalendarEvent/copy" => calendar_event::copy(ctx, &args).await,
        "CalendarEventNotification/get" => single(calendar_notification::get(ctx, &args).await?),
        "CalendarEventNotification/changes" => {
            calendar::check_enabled(ctx)?;
            single(changes(ctx, &args, "CalendarEventNotification", 'n').await?)
        }
        "CalendarEventNotification/set" => single(calendar_notification::set(ctx, &args).await?),
        "CalendarEventNotification/query" => single(calendar_notification::query(ctx, &args).await?),
        "ParticipantIdentity/get" => single(calendar::identities_get(ctx, &args).await?),
        "ParticipantIdentity/changes" => {
            calendar::check_enabled(ctx)?;
            single(changes(ctx, &args, "ParticipantIdentity", 'u').await?)
        }
        "ParticipantIdentity/set" => single(calendar::identities_set(ctx, &args).await?),
        "AddressBook/get" => single(address_book::get(ctx, &args).await?),
        "AddressBook/changes" => {
            address_book::check_enabled(ctx)?;
            single(changes(ctx, &args, "AddressBook", 'b').await?)
        }
        "AddressBook/set" => single(address_book::set(ctx, &args).await?),
        "ContactCard/get" => single(contact_card::get(ctx, &args).await?),
        "ContactCard/changes" => {
            address_book::check_enabled(ctx)?;
            single(changes(ctx, &args, "ContactCard", 'k').await?)
        }
        "ContactCard/set" => single(contact_card::set(ctx, &args).await?),
        "ContactCard/query" => single(contact_card::query(ctx, &args).await?),
        "SieveScript/get" => single(sieve::get(ctx, &args).await?),
        "SieveScript/changes" => single(changes(ctx, &args, "SieveScript", 'r').await?),
        "SieveScript/set" => single(sieve::set(ctx, &args).await?),
        "SieveScript/query" => single(sieve::query(ctx, &args).await?),
        "SieveScript/validate" => single(sieve::validate(ctx, &args).await?),
        "AddressSuggestion/query" => single(suggest::query(ctx, &args).await?),
        "Principal/get" => single(principal::get(ctx, &args).await?),
        "Principal/query" => single(principal::query(ctx, &args).await?),
        "Principal/changes" => single(principal::changes(ctx, &args).await?),
        "Principal/queryChanges" => Err(MethodError::kind("cannotCalculateChanges")),
        "Principal/getAvailability" => single(principal::get_availability(ctx, &args).await?),
        "MaskedEmail/get" => single(masked::get(ctx, &args).await?),
        "MaskedEmail/changes" => single(changes(ctx, &args, "MaskedEmail", 'x').await?),
        "MaskedEmail/set" => single(masked::set(ctx, &args).await?),
        "SignatureSettings/get" => single(signatures::get(ctx, &args).await?),
        "SignatureSettings/set" => single(signatures::set(ctx, &args).await?),
        "ProfilePicture/get" => single(profile::get(ctx, &args).await?),
        "ProfilePicture/set" => single(profile::set(ctx, &args).await?),
        "AssistProvider/get" => single(assist::provider_get(ctx, &args).await?),
        "AssistProvider/set" => single(assist::provider_set(ctx, &args).await?),
        "AssistProvider/models" => single(assist::provider_models(ctx, &args).await?),
        "AssistProvider/chatgptLogin" => single(assist::chatgpt_login(ctx, &args).await?),
        "AssistProvider/chatgptPoll" => single(assist::chatgpt_poll(ctx, &args).await?),
        "AssistSettings/get" => single(assist::settings_get(ctx, &args).await?),
        "AssistSettings/set" => single(assist::settings_set(ctx, &args).await?),
        "Assist/compose" => single(assist::compose(ctx, &args).await?),
        "Assist/summarize" => single(assist::summarize(ctx, &args).await?),
        "Assist/spamCheck" => single(assist::spam_check(ctx, &args).await?),
        "Assist/extractEvents" => single(assist::extract_events(ctx, &args).await?),
        "Assist/estimate" => single(assist::estimate(ctx, &args).await?),
        "Assist/usage" => single(assist::usage(ctx, &args).await?),
        "AssistLabel/get" => single(assist::label_get(ctx, &args).await?),
        "AssistLabel/set" => single(assist::label_set(ctx, &args).await?),
        "AssistLabel/log" => single(assist::label_log(ctx, &args).await?),
        "AssistLabel/undo" => single(assist::label_undo(ctx, &args).await?),
        "AssistLabel/apply" => single(assist::label_apply(ctx, &args).await?),
        "AssistLabel/suggest" => single(assist::label_suggest(ctx, &args).await?),
        "AssistLabel/checkOverlap" => single(assist::label_check_overlap(ctx, &args).await?),
        "Space/capture" => single(space::capture(ctx, &args).await?),
        "SpaceNote/process" => single(space::process(ctx, &args).await?),
        "SpaceNote/undo" => single(space::undo(ctx, &args).await?),
        "Space/prompt" => single(space::prompt(ctx, &args).await?),
        "Space/review" => single(space::review(ctx, &args).await?),
        "Space/linksFor" => single(space::links_for(ctx, &args).await?),
        "SpaceTask/moveToTomorrow" => single(space::move_to_tomorrow(ctx, &args).await?),
        _ if capability_of_space(name).is_some() => {
            let (type_name, method) = name.split_once('/').unwrap_or_default();
            let kind = capability_of_space(name).unwrap_or(uwumail_store::space::Kind::Note);
            match method {
                "get" => single(space::get(ctx, &args, kind).await?),
                "changes" => single(changes(ctx, &args, type_name, kind.prefix()).await?),
                "query" => single(space::query(ctx, &args, kind).await?),
                "queryChanges" => Err(MethodError::kind("cannotCalculateChanges")),
                "set" => single(space::set(ctx, &args, kind).await?),
                _ => Err(MethodError::kind("unknownMethod")),
            }
        }
        "BackupEmail/query" => single(backup_email::query(ctx, &args).await?),
        "BackupEmail/get" => single(backup_email::get(ctx, &args).await?),
        "BackupEmail/restore" => single(backup_email::restore(ctx, &args).await?),
        _ => Err(MethodError::kind("unknownMethod")),
    }
}

fn capability_of_space(name: &str) -> Option<uwumail_store::space::Kind> {
    space::kind_of(name.split('/').next().unwrap_or_default())
}

/// `ids` of a /get call: `None` means all, which the caller may refuse for large types.
pub fn get_ids(args: &Value) -> MethodResult<Option<Vec<String>>> {
    match args.get("ids") {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Array(items)) => {
            if items.len() > MAX_OBJECTS_IN_GET {
                return Err(MethodError::kind("requestTooLarge"));
            }
            items
                .iter()
                .map(|item| {
                    item.as_str()
                        .map(str::to_owned)
                        .ok_or_else(|| MethodError::invalid_arguments("ids must be strings"))
                })
                .collect::<MethodResult<Vec<_>>>()
                .map(|ids| Some(dedup(ids)))
        }
        Some(_) => Err(MethodError::invalid_arguments("ids must be an array or null")),
    }
}

/// The most `properties` (or `bodyProperties`, ...) one call may name. Every property is work for
/// every object: a request naming `uwuSafeHtml` a thousand times cleaned each message's HTML a
/// thousand times. Clients name a few dozen; the longest lists, all of an object, stay below this.
pub const MAX_PROPERTIES: usize = 100;

/// `list` in its order, without repeats: what was asked for twice is done once.
fn dedup(list: Vec<String>) -> Vec<String> {
    let mut seen = std::collections::HashSet::with_capacity(list.len());
    list.into_iter().filter(|item| seen.insert(item.clone())).collect()
}

/// The requested `properties`, or the defaults, each once and at most [`MAX_PROPERTIES`]. `id` is
/// always included.
pub fn properties(args: &Value, key: &str, defaults: &[&str]) -> MethodResult<Vec<String>> {
    let mut list: Vec<String> = match args.get(key) {
        None | Some(Value::Null) => defaults.iter().map(|p| p.to_string()).collect(),
        Some(Value::Array(items)) if items.len() > MAX_PROPERTIES => {
            return Err(MethodError::invalid_arguments(format!("{key} may name at most {MAX_PROPERTIES} properties")));
        }
        Some(Value::Array(items)) => dedup(
            items
                .iter()
                .map(|p| {
                    p.as_str()
                        .map(str::to_owned)
                        .ok_or_else(|| MethodError::invalid_arguments(format!("{key} must be strings")))
                })
                .collect::<MethodResult<_>>()?,
        ),
        Some(_) => return Err(MethodError::invalid_arguments(format!("{key} must be an array"))),
    };
    if key == "properties" && !list.iter().any(|p| p == "id") {
        list.insert(0, "id".into());
    }
    Ok(list)
}

/// Keeps only the requested properties of an object.
pub fn pick(object: Map<String, Value>, properties: &[String]) -> Value {
    let mut out = Map::with_capacity(properties.len());
    for property in properties {
        if let Some(value) = object.get(property) {
            out.insert(property.clone(), value.clone());
        }
    }
    Value::Object(out)
}

pub fn if_in_state(args: &Value, state: &str) -> MethodResult<()> {
    match args.get("ifInState").and_then(Value::as_str) {
        Some(expected) if expected != state => Err(MethodError::kind("stateMismatch")),
        _ => Ok(()),
    }
}

/// Changes one /changes answer lists at most; clients follow `hasMoreChanges` for the rest.
const MAX_CHANGES: usize = 5000;

/// Shared /changes implementation over the store's change log.
async fn changes(ctx: &Ctx<'_>, args: &Value, kind: &str, prefix: impl std::fmt::Display) -> MethodResult<Value> {
    let since = args
        .get("sinceState")
        .and_then(Value::as_str)
        .ok_or_else(|| MethodError::invalid_arguments("sinceState is required"))?;
    let since: i64 = since.parse().map_err(|_| MethodError::kind("cannotCalculateChanges"))?;
    let max_changes = match args.get("maxChanges") {
        None | Some(Value::Null) => MAX_CHANGES,
        Some(value) => match value.as_u64() {
            Some(0) | None => return Err(MethodError::invalid_arguments("maxChanges must be a positive integer")),
            Some(max) => (max as usize).min(MAX_CHANGES),
        },
    };
    let Changes { mut created, mut updated, mut destroyed, new_state, has_more } =
        match ctx.kind_changes(kind, since, max_changes).await {
            Ok(changes) => changes,
            Err(uwumail_store::StoreError::Invalid(_)) => return Err(MethodError::kind("cannotCalculateChanges")),
            Err(err) => return Err(err.into()),
        };
    sharing::filter_changes(ctx, kind, &mut created, &mut updated, &mut destroyed).await?;
    let format = |list: Vec<i64>| list.into_iter().map(|id| format!("{prefix}{id}")).collect::<Vec<_>>();
    let mut response = json!({
        "accountId": ctx.account_id(),
        "oldState": since.to_string(),
        "newState": new_state.to_string(),
        "hasMoreChanges": has_more,
        "created": format(created),
        "updated": format(updated),
        "destroyed": format(destroyed),
    });
    if kind == "Mailbox" {
        response["updatedProperties"] = Value::Null;
    }
    Ok(response)
}

/// The page of a sorted /query result that `position` or `anchor`, `anchorOffset` and `limit`
/// ask for (RFC 8620, section 5.5), as the response.
pub fn query_response(
    ctx: &Ctx<'_>,
    args: &Value,
    state: String,
    ids: Vec<String>,
    max_limit: usize,
) -> MethodResult<Value> {
    let total = ids.len();
    let mut position = match args.get("anchor").and_then(Value::as_str) {
        Some(anchor) => {
            let index = ids.iter().position(|id| id == anchor).ok_or_else(|| MethodError::kind("anchorNotFound"))?;
            anchored(index, args.get("anchorOffset").and_then(Value::as_i64).unwrap_or(0))
        }
        None => match args.get("position").and_then(Value::as_i64).unwrap_or(0) {
            p if p < 0 => total.saturating_sub(p.unsigned_abs() as usize),
            p => p as usize,
        },
    };
    position = position.min(total);
    let asked = match args.get("limit") {
        None | Some(Value::Null) => None,
        Some(value) => {
            Some(value.as_u64().ok_or_else(|| MethodError::invalid_arguments("limit must be a positive number"))?
                as usize)
        }
    };
    let limit = asked.unwrap_or(max_limit).min(max_limit);
    let page: Vec<String> = ids.into_iter().skip(position).take(limit).collect();
    let mut response = json!({
        "accountId": ctx.account_id(),
        "queryState": state,
        "canCalculateChanges": false,
        "position": position,
        "ids": page,
    });
    if args.get("calculateTotal").and_then(Value::as_bool).unwrap_or(false) {
        response["total"] = json!(total);
    }
    let capped = match asked {
        Some(asked) => asked > max_limit,
        None => total - position > max_limit,
    };
    if capped {
        response["limit"] = json!(limit);
    }
    Ok(response)
}

/// Counts the objects of a /set call against the limit.
/// How long one request may spend on calendar events, contact cards and parsing mail in all its
/// method calls together: without it, each of the calls in a request would get a query's limit
/// anew, and /get and /set none (security-audit-0.7.0 S-45, 0.8.0 C-1, 0.16.0 PROTOCOLS-9).
const REQUEST_TIME_LIMIT: std::time::Duration = std::time::Duration::from_secs(15);

/// When the request's time for calendar and contact work is up.
pub fn request_deadline(ctx: &Ctx<'_>) -> std::time::Instant {
    ctx.started + REQUEST_TIME_LIMIT
}

/// The most a query filter may hold, operators and conditions together. Each condition is checked
/// against every object, and a text condition reads the object's whole text, so a request-sized
/// filter against one large object ran for hours without looking at the clock
/// (security-audit-0.8.0 C-2). Search forms and apps use a handful.
const MAX_FILTER_CONDITIONS: usize = 100;

/// Refuses a filter with more than [`MAX_FILTER_CONDITIONS`] operators and conditions.
pub fn check_filter_size(filter: Option<&Value>) -> MethodResult<()> {
    fn count(value: &Value, total: &mut usize) -> bool {
        *total += 1;
        if *total > MAX_FILTER_CONDITIONS {
            return false;
        }
        let conditions = value.get("conditions").and_then(Value::as_array).map_or(&[][..], Vec::as_slice);
        conditions.iter().all(|condition| count(condition, total))
    }
    match filter {
        Some(filter) if !filter.is_null() && !count(filter, &mut 0) => Err(MethodError::new(
            "unsupportedFilter",
            format!("a filter may have at most {MAX_FILTER_CONDITIONS} operators and conditions"),
        )),
        _ => Ok(()),
    }
}

/// What mail methods answer once the request's time is up.
pub const OUT_OF_TIME: &str = "this request has used up its time for reading mail; send the rest in a new request";

/// The most sort comparators a query may have. Each becomes a sort key computed for every object,
/// some with a lookup of their own; apps use one or two (security-audit-0.16.0 PROTOCOLS-9).
const MAX_SORT_COMPARATORS: usize = 10;

/// Refuses a sort with more than [`MAX_SORT_COMPARATORS`] comparators.
pub fn check_sort_size(sort: &[Value]) -> MethodResult<()> {
    if sort.len() > MAX_SORT_COMPARATORS {
        return Err(MethodError::new(
            "unsupportedSort",
            format!("a sort may have at most {MAX_SORT_COMPARATORS} comparators"),
        ));
    }
    Ok(())
}

pub fn check_set_size(args: &Value) -> MethodResult<()> {
    let count = args.get("create").and_then(Value::as_object).map_or(0, Map::len)
        + args.get("update").and_then(Value::as_object).map_or(0, Map::len)
        + args.get("destroy").and_then(Value::as_array).map_or(0, Vec::len);
    if count > MAX_OBJECTS_IN_SET {
        return Err(MethodError::kind("requestTooLarge"));
    }
    Ok(())
}

/// Collects /set results into the response shape.
#[derive(Default)]
pub struct SetResponse {
    pub created: Map<String, Value>,
    pub not_created: Map<String, Value>,
    pub updated: Map<String, Value>,
    pub not_updated: Map<String, Value>,
    pub destroyed: Vec<String>,
    pub not_destroyed: Map<String, Value>,
}

impl SetResponse {
    pub fn finish(self, account_id: String, old_state: String, new_state: String) -> Value {
        let map_or_null = |map: Map<String, Value>| if map.is_empty() { Value::Null } else { Value::Object(map) };
        json!({
            "accountId": account_id,
            "oldState": old_state,
            "newState": new_state,
            "created": map_or_null(self.created),
            "notCreated": map_or_null(self.not_created),
            "updated": map_or_null(self.updated),
            "notUpdated": map_or_null(self.not_updated),
            "destroyed": if self.destroyed.is_empty() { Value::Null } else { json!(self.destroyed) },
            "notDestroyed": map_or_null(self.not_destroyed),
        })
    }
}

/// Where a page starts that begins `offset` places from the anchor at `index`, never before the
/// start. `anchorOffset` is whatever the client sends; `i64::MAX` overflowed the addition
/// (security-audit-0.16.0 PANIC-I1).
pub fn anchored(index: usize, offset: i64) -> usize {
    usize::try_from((index as i64).saturating_add(offset).max(0)).unwrap_or(usize::MAX)
}

/// Seconds since the Unix epoch.
pub fn unix_now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)
}

#[cfg(test)]
mod anchor_tests {
    use super::anchored;

    #[test]
    fn anchor_offsets_of_any_size() {
        assert_eq!(anchored(5, -2), 3);
        assert_eq!(anchored(5, -20), 0);
        assert_eq!(anchored(5, i64::MIN), 0);
        assert_eq!(anchored(5, i64::MAX), i64::MAX as usize);
    }
}
