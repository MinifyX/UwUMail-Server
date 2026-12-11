//! The newsletter bridge at delivery (docs/news.md): mail a person reads in News goes to their
//! Newsletter mailbox and becomes an item; spam never does. Names and addresses are made up.

use uwumail_store::{MailboxRole, NewsConfig, NewsItemFilter, NewsMailRule, NewsSourceSettings, Store};

use crate::flow::{RawSession, TestServer, forged_bank_mail, start};

fn switch_on(store: &Store) {
    store.set_news_config(NewsConfig { enabled: true, ..NewsConfig::default() });
}

async fn hand_in(server: &TestServer, message: &str) {
    hand_in_from(server, "letter@news.shop.test", message).await;
}

async fn hand_in_from(server: &TestServer, envelope: &str, message: &str) {
    let mut session = RawSession::connect(server.mx).await;
    assert!(session.command("EHLO relay.local").await.starts_with("250"));
    assert!(session.command(&format!("MAIL FROM:<{envelope}>")).await.starts_with("250"));
    assert!(session.command("RCPT TO:<mini@a.test>").await.starts_with("250"));
    assert!(session.command("DATA").await.starts_with("354"));
    let reply = session.command(&format!("{message}.")).await;
    assert!(reply.starts_with("250"), "{reply}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_newsletter_goes_to_the_newsletter_folder_it_takes_over() {
    let a = start("a.test", &["mini"], &[]).await;
    let store = a.smtp.store();
    switch_on(store);
    let mini = store.account("mini@a.test").await.unwrap().unwrap().id;
    a.smtp.dns_cache().pin_txt("news.shop.test", "v=spf1 ip4:127.0.0.1 -all").unwrap();
    for name in ["_dmarc.news.shop.test", "_dmarc.shop.test", "relay.local"] {
        a.smtp.dns_cache().pin_no_txt(name);
    }
    // A folder of that name from before, without a role: it becomes the Newsletter mailbox.
    let own = store.create_mailbox(mini, "Newsletter", None, None, 9, true).await.unwrap();
    let source =
        store.create_news_mail_source(mini, NewsMailRule::Domain("shop.test".into()), NewsSourceSettings::default());
    let source = source.await.unwrap();

    hand_in(
        &a,
        "From: Shop <letter@news.shop.test>\r\nTo: mini@a.test\r\nSubject: Neue Kratzbäume\r\n\
         List-Id: Shop news <news.shop.test>\r\n\r\nDiese Woche im Angebot.\r\n",
    )
    .await;
    // Delivered before the 250.
    let filed = store.emails_in_mailbox(own, 50).await.unwrap();
    assert_eq!(filed.len(), 1, "the newsletter is in its folder");
    assert!(a.inbox("mini@a.test").await.is_empty(), "not in the inbox");
    let mailboxes = store.mailboxes(mini).await.unwrap();
    let newsletter: Vec<_> = mailboxes.iter().filter(|m| m.name.starts_with("Newsletter")).collect();
    assert_eq!(newsletter.len(), 1, "no second folder: {newsletter:?}");
    assert_eq!(newsletter[0].role, Some(MailboxRole::Newsletter));

    let items = store.query_news_items(mini, NewsItemFilter::default()).await.unwrap();
    let got = store.news_items(mini, items).await.unwrap();
    assert_eq!(got.len(), 1);
    assert_eq!((got[0].source_id, got[0].email_id), (source, Some(filed[0].id)));
    assert_eq!(got[0].title, "Neue Kratzbäume");
    assert!(!got[0].read);
}

#[tokio::test(flavor = "multi_thread")]
async fn spam_is_never_news() {
    let a = start("a.test", &["mini"], &[]).await;
    let store = a.smtp.store();
    switch_on(store);
    let mini = store.account("mini@a.test").await.unwrap().unwrap().id;
    let rule = NewsMailRule::Sender("security@bank.test".into());
    store.create_news_mail_source(mini, rule, NewsSourceSettings::default()).await.unwrap();

    let reply = forged_bank_mail(&a, "v=DMARC1; p=quarantine").await;
    assert!(reply.starts_with("250"), "{reply}");
    assert_eq!(a.mailbox("mini@a.test", MailboxRole::Junk).await.len(), 1, "a quarantined forgery stays in Junk");
    assert!(store.query_news_items(mini, NewsItemFilter::default()).await.unwrap().is_empty());
    let mailboxes = store.mailboxes(mini).await.unwrap();
    assert!(mailboxes.iter().all(|m| m.role != Some(MailboxRole::Newsletter)), "no Newsletter mailbox for spam");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_forged_newsletter_sender_is_delivered_as_usual() {
    let a = start("a.test", &["mini"], &[]).await;
    let store = a.smtp.store();
    switch_on(store);
    let mini = store.account("mini@a.test").await.unwrap().unwrap().id;
    for name in ["other.test", "_dmarc.news.shop.test", "_dmarc.shop.test", "relay.local"] {
        a.smtp.dns_cache().pin_no_txt(name);
    }
    let rule = NewsMailRule::Domain("shop.test".into());
    store.create_news_mail_source(mini, rule, NewsSourceSettings::default()).await.unwrap();

    // Nothing vouches for the From: no SPF or DKIM for shop.test, no DMARC.
    hand_in_from(
        &a,
        "someone@other.test",
        "From: Shop <letter@news.shop.test>\r\nTo: mini@a.test\r\nSubject: Konto bestätigen\r\n\
         List-Id: Shop news <news.shop.test>\r\n\r\nBitte hier klicken.\r\n",
    )
    .await;
    assert_eq!(a.inbox("mini@a.test").await.len(), 1, "delivered as usual");
    assert!(store.query_news_items(mini, NewsItemFilter::default()).await.unwrap().is_empty());
    let mailboxes = store.mailboxes(mini).await.unwrap();
    assert!(mailboxes.iter().all(|m| m.role != Some(MailboxRole::Newsletter)), "no Newsletter mailbox");
}
