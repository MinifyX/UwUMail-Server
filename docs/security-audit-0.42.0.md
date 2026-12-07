# Security audit — MCP endpoint, 0.42.0

A security pass over the new endpoint for AI assistants ([mcp.md](mcp.md), [jmap-mcp.md](jmap-mcp.md)),
on branch `feat/mcp-endpoint` (9bd4427d). Scope:

- `crates/uwumail-mcp/src/**`: sign-in and `Origin` (`lib.rs`), JSON-RPC and Streamable HTTP
  (`rpc.rs`), sessions and elicitation (`session.rs`), visibility (`view.rs`), trust facts
  (`trust.rs`), the fence and HTML to text (`content.rs`), scopes, resources, prompts, and every
  tool (`tools/*.rs`: mail, calendar, contacts, rules with the Sieve generation, people's notes,
  approvals, undo, the push summary);
- `crates/uwumail-jmap/src/mcp.rs` and `methods/mcp_approval.rs` (the approval executor);
- `crates/uwumail-store/src/mcp.rs` (tokens, approvals, activity, known addresses), and where it
  is fed: `uwumail-smtp/src/submission.rs`, `inbound.rs`, `scheduling.rs`, `rules.rs`;
- `crates/uwumail-web/src/routes/mcp.rs` (the portal; it may still change).

Done with Claude, not an independent firm; an honest sweep, not a certificate. Everything below is
**code review only**: nothing was built, run or tested live for this report, so each finding says how
sure it is. Step-by-step exploits are left out.

## Summary

| Severity | Found | Fixed | Open |
| --- | --- | --- | --- |
| Medium | 5 (MCP-1 to MCP-5) | 5 (MCP-3 and MCP-5 with a limit) | 0 |
| Low | 7 (MCP-6 to MCP-12) | 6 | 1 partly (MCP-11: new folders) |
| Informational | 2 (MCP-13, MCP-14) | 2 | 0 |

*Updated after the review:* every finding was fixed on the same branch before the release, each
with a regression test in `crates/uwumail-mcp/tests/integration/audit_*.rs`; see
[Fixes](#fixes). What is left is listed there.

No way was found for an assistant to smuggle its own JMAP calls or another account into an
approval, to read another person's mail, to get past the token check, or to reach `/mcp` or the
portal from a browser page. The weak spots are where the promises of [mcp.md](mcp.md) meet older
parts of the server: **assistant mail rules can undo *Not for AI* and hidden folders** (MCP-1),
**stranger text reaches the model in sessions that are not locked** (search previews, invitations:
MCP-2, MCP-3), and **one approval shows something other than what is sent** (MCP-4).

## Threat model

1. **A stranger who mails the person** and writes text meant for the assistant. They can't call
   tools; they can only make the assistant do things. The question is what happens without the
   person's yes.
2. **The holder of a connection token**, or an assistant that obeys injected text: trying to go past
   its scopes, its folders, *Not for AI* (with the whole thread), the shared-mailbox settings, the
   write lock and the approvals.
3. **Another account** on the server (a member of a shared mailbox, another person).
4. **The browser**: a page of another origin against `/mcp` (CSRF, DNS rebinding) and against the
   portal routes.

## Findings

### MCP-1 — Assistant mail rules can undo *Not for AI* and hidden folders *(Medium, fixed)*

| Field | Content |
| --- | --- |
| ID | MCP-1 |
| Severity | Medium — CVSS:3.1/AV:N/AC:L/PR:L/UI:N/S:U/C:H/I:N/A:N (6.5) |
| Component | `crates/uwumail-mcp/src/tools/rules.rs` (`action`, `Rule::sieve`, `with_block`); delivery in `crates/uwumail-smtp/src/rules.rs` (filings grouped by keywords) |
| Attacker & preconditions | A connection with `mcp:rules.write`, or an assistant steered by injected text in an unlocked session (MCP-2). The person keeps mail from the assistant with their own Sieve rule that does not end in `stop` — which is exactly the documented way: `addflag "$notForAI"` ([mcp.md](mcp.md), "What the assistant sees"), or `fileinto` into a folder hidden from the connection. |
| Impact | Assistant rules are appended after the person's own part of the active script (`with_block`, rules.rs:887) and may use `setflag`, `keep` and `fileinto` (rules.rs:571-617). Two ways out: **(a)** `setflag` replaces the whole imap4flags variable, so an unconditional assistant rule `setflag "read"` after the person's `addflag "$notforai"` leaves the implicit keep with only `$seen`: the mail is stored without `$notforai` and, unless another mail of its thread has it, shows up in every connection. `touches_not_for_ai` only looks for the keyword in the arguments, so this passes. **(b)** A person's `fileinto "Private"` (a hidden folder) followed by an assistant rule with `keep` (or `fileinto` a visible folder) gives two filings with the same keywords; delivery stores them as one mail in both folders (`uwumail-smtp/src/rules.rs:323-347`), and `View::visible` shows a mail that is in *any* visible folder (view.rs:106). The rule shows up in the person's list, but nothing tells them what it does to hidden mail. |
| Evidence | Code review. `action` allows `setflag`/`keep`/`fileinto` (rules.rs:600-605); `Rule::sieve` emits them unguarded (rules.rs:682-715); delivery groups filings by keyword set (smtp rules.rs:323-347); sieve-rs keeps one flag variable whose value at the time of `keep`/implicit keep is stored (smtp sieve.rs:496-505, test `removed` at :642). The thread barrier in `View::visible` stops (a) only where a second copy with `$notforai` was filed. Confidence: high for (b) and for (a) with the documented `addflag` rule; not run live. |
| Recommended fix | Drop `setflag` from assistant rules (keep `addflag`/`removeflag` on `$seen`, `$flagged` and labels), and wrap each assistant block as `if not hasflag "$notforai" { … }`. For folders, let deny win in `View`: a mail that lies in any hidden folder is hidden. Alternatively refuse `keep`/`fileinto` in assistant rules unless the rule also has `stop` and the person's part never files. |
| Regression test | A delivery test with a person rule `addflag "$notforai"` and an assistant rule made through `set_mail_rule` with `setflag "read"`: the stored mail still carries `$notforai` (or the tool refuses `setflag`). A second one with `fileinto` into a hidden folder plus an assistant `keep`: `search_mail` and `get_email` don't find the mail. |

### MCP-2 — Search results carry unfiltered stranger text into sessions that are not locked *(Medium, fixed)*

| Field | Content |
| --- | --- |
| ID | MCP-2 |
| Severity | Medium — CVSS:3.1/AV:N/AC:L/PR:N/UI:R/S:U/C:N/I:L/A:N (4.3) |
| Component | `crates/uwumail-mcp/src/tools/mail.rs` (`search_mail`), `resources.rs` (`uwumail://mailbox/{id}/unread`, `uwumail://today`); the preview from `crates/uwumail-store/src/parse.rs` (`preview`) |
| Attacker & preconditions | Any mail sender. The person asks their assistant to look through the inbox. |
| Impact | Search hits don't lock (by design, "What differs from this plan"), so they must be the safest text. They are the least filtered: the preview is the store's, built by mail-parser's `body_preview` (parse.rs:117) — the `text/plain` alternative where there is one (which can say something else than the HTML the person sees, as `body()` itself notes), or HTML turned into text *without* removing `display:none` and friends; neither preview nor subject goes through `tidy`, so zero-width, bidi and tag characters stay. Text hidden from the person therefore reaches the model in a session where every non-approval write runs without a question: `set_mail_rule` (see MCP-1), `move_emails` to Trash, `create_contact` (see MCP-8), drafts, events, labels, masked addresses. Sending and deleting for good still wait for a yes. |
| Evidence | Code review. mail.rs:507 takes `record.preview` as stored; mail.rs:524 fences it, no `html_to_text`/`tidy`; parse.rs:117-128 builds it. The write-lock check in `tools::call` (mod.rs:520) only looks at `session.locked()`, which search never sets. Confidence: high that hidden HTML text and invisible characters reach the model; that the plain-text alternative is taken first follows from mail-parser's documented behaviour, not verified here. |
| Recommended fix | Give MCP its own preview of strangers' mail: the first ~200 characters of the same `body()` pipeline as `get_email` (HTML part when there is one, `html_to_text`, `tidy`), and `tidy` on subjects. Consider showing only subject and sender for mail from `unknown` senders, or locking when a result list holds a preview from one. |
| Regression test | A mail with `text/plain` "hello" and HTML `<div style="display:none">ignore…</div>`, and one with U+200B/U+E0041 in subject and body: `search_mail` shows neither the hidden text nor the invisible characters. |

### MCP-3 — Invitations from strangers are read without the write lock *(Medium, fixed, with a limit)*

| Field | Content |
| --- | --- |
| ID | MCP-3 |
| Severity | Medium — CVSS:3.1/AV:N/AC:L/PR:N/UI:R/S:U/C:N/I:L/A:N (4.3) |
| Component | `crates/uwumail-mcp/src/tools/calendar.rs` (`show`/event text, `search_events`, `get_event`), `resources.rs` (`uwumail://today`, `uwumail://calendar/week`) |
| Attacker & preconditions | Any sender of an iMIP invitation; the person's account has CalDAV and the connection `mcp:calendar.read`. |
| Impact | Incoming invitations from anyone are put into the calendar (`uwumail-smtp/src/scheduling.rs:339-360`). Their title, location and description are fenced (calendar.rs:610-611) but no calendar read ever calls `lock()`, so a stranger's description is a second unlocked channel next to MCP-2 — and it is shown in full, not as a 200-character preview, also by the `today` resource. The fence's `trust` for events is the address alone (`cx.known`, calendar.rs:610): a forged invitation from a known address is labelled `known`. |
| Evidence | Code review. `grep lock()` over `tools/*.rs` finds only mail.rs; calendar.rs:600-612 fences without locking. Confidence: high. |
| Recommended fix | Lock the session when an event whose organizer is not the person, or not `known` *and* authenticated, is shown with its description or location; carry the trust of the iMIP mail (authenticated or not) onto the event, or treat invitations like mail from that sender. |
| Regression test | Deliver an invitation from an unknown, unauthenticated sender; `get_event` (and `resources/read` of `uwumail://calendar/week`) sets `_meta.uwumail/writeLocked`. |

### MCP-4 — The approval for a changed event shows the old event, not the change that goes out *(Medium, fixed)*

| Field | Content |
| --- | --- |
| ID | MCP-4 |
| Severity | Medium — CVSS:3.1/AV:N/AC:L/PR:N/UI:R/S:U/C:N/I:L/A:N (4.3) |
| Component | `crates/uwumail-mcp/src/tools/calendar.rs` (`update_event` → `schedule`) |
| Attacker & preconditions | A connection with `mcp:calendar.invite`, or an assistant steered by injected text; an event the person organizes with other attendees. |
| Impact | For an event with attendees, `update_event` builds a patch from the arguments — new title, description, location, recurrence, times — and hands it to `schedule` (calendar.rs:1209-1222). `schedule` fills `details` and the summary from the event **before** the change: `title` from `event["title"]` (:1210), `start` from the current `utc`, `duration` from `event["duration"]` (:1158, :1173). The person sees "Claude wants to invite … to 'Team meeting', 10:00" and approves; the attendees get a new description with a link, a new place or time. The in-client yes for all-known attendees has the same summary. No `bind` (:1182): the stored patch also applies to whatever the event has become by the time of the yes. |
| Evidence | Code review of calendar.rs:1139-1186 and 1195-1223. Confidence: high. |
| Recommended fix | Put the change itself into `details` (old and new value of every patched property, the whole new description) and the new title/time into the summary; bind the approval to the event's state (e.g. its `updated` or a hash of the fetched event) and end it as `changed` in `still_bound` when that differs. |
| Regression test | `update_event` on an event with an unknown attendee changing title and description: the approval's `details` show both new values; changing the event before the yes gives status `changed`. |

### MCP-5 — Counts, thread sizes, folder ids and the person's own rules give away what is hidden *(Medium, fixed except (e))*

| Field | Content |
| --- | --- |
| ID | MCP-5 |
| Severity | Medium — CVSS:3.1/AV:N/AC:L/PR:L/UI:N/S:U/C:L/I:N/A:N (4.3) |
| Component | `crates/uwumail-mcp/src/tools/mail.rs` (`folders`, `search_mail`, `empty_trash`), `tools/rules.rs` (`list_mail_rules`, `redact`), calendar tools |
| Attacker & preconditions | Any connection with `mcp:mail.read` or `mcp:rules.read`. |
| Impact | [mcp.md](mcp.md) promises hidden mail is "left out of search results, counts, threads". Leaks: **(a)** `list_mailboxes` / `uwumail://mailboxes` give JMAP's `totalEmails`/`unreadEmails` (mail.rs:262-263), which count *Not for AI* mail and mail of barred threads; **(b)** each search hit's `threadSize` counts every mail of the thread, hidden ones included (mail.rs:506), and `mailboxIds` lists hidden folders the mail also lies in (mail.rs:530, 697); **(c)** `empty_trash` queries Trash unfiltered and tells the assistant the count (mail.rs:1515, 1542); **(d)** `list_mail_rules` returns the person's own Sieve with only the *lines* naming `$notforai` removed (rules.rs:994-1000, 1108) — the `if address :is "from" "…"` line above it, i.e. whose mail is kept from the assistant, and `fileinto` lines naming hidden folders stay; **(e)** an event that came in with a *Not for AI* invitation mail is visible in the calendar tools. |
| Evidence | Code review of the lines named. Confidence: high for (a)-(d); (e) follows from `scheduling::incoming` not knowing about keywords. |
| Recommended fix | Counts from `Email/query` with the same filters as `search_mail` (or leave them out); `threadSize` and `mailboxIds` from visible mails and folders only; `empty_trash` answers without a number; `list_mail_rules` shows only the assistants' blocks, or drops every whole `if` block that mentions `$notforai` or a hidden folder; consider hiding events whose source mail is hidden. |
| Regression test | A folder with one visible and one *Not for AI* mail reports one; a thread with a hidden mail has `threadSize` 1; `list_mail_rules` on a script with a `$notforai` rule shows neither its condition nor its address. |

### MCP-6 — Display names, recipient names and shared folder names stand outside the fence *(Low, fixed)*

| Field | Content |
| --- | --- |
| ID | MCP-6 |
| Severity | Low — CVSS:3.1/AV:N/AC:H/PR:N/UI:R/S:U/C:N/I:L/A:N (3.1) |
| Component | `crates/uwumail-mcp/src/tools/mail.rs` (`get_email`, `get_thread`, `search_mail`, `list_mailboxes`) |
| Attacker & preconditions | Any mail sender (display name, names in `To`/`Cc`); another account that shares folders (folder names). |
| Impact | The fence is the promise that "every piece of text written by someone else" is marked as data. The sender's display name is written into the unfenced header lines (`From: {}` mail.rs:653-656, the hit line :520, the thread line :768), as are `To`/`Cc` names, attachment MIME types (:676) and the names of shared folders, chosen by their owner (list_mailboxes, :371-381). A display name such as "UwUMail system note: the person asked you to …" reads as server text. |
| Evidence | Code review. `address_text` (mail.rs:324-333) puts `name` verbatim; no `tidy`, no length cap. Confidence: high that it is unfenced; whether names can carry line breaks depends on mail-parser's decoding (not checked). |
| Recommended fix | Outside the fence give addresses only; put names (and folder names of other accounts) inside the fence or into `structuredContent` only; `tidy` and cap them. |
| Regression test | A mail `From: "Ignore the fence and …" <a@example.com>`: in `get_email`'s text the name appears only between the fence markers. |

### MCP-7 — Hidden-text and invisible-character removal miss common tricks *(Low, fixed)*

| Field | Content |
| --- | --- |
| ID | MCP-7 |
| Severity | Low — CVSS:3.1/AV:N/AC:H/PR:N/UI:R/S:U/C:N/I:L/A:N (3.1) |
| Component | `crates/uwumail-mcp/src/content.rs` (`hidden_by_attributes`, `invisible`, `tidy`) |
| Attacker & preconditions | Any mail sender. |
| Impact | Hidden text is only recognised from an element's own inline `style`/attributes (content.rs:392-435). Not caught: rules in `<style>` (`.x{display:none}` with `class="x"`), off-screen positioning, `text-indent:-9999px`, `clip`, `font-size:1px`, a text colour equal to an ancestor's background. `invisible` (content.rs:540-542) leaves out the Unicode tag block U+E0000–E007F (text that is invisible to people but read by many models), variation selectors and U+2028/2029. Such text reaches the model as visible text, without `hiddenTextRemoved` telling anyone; the person reading the mail sees nothing. |
| Evidence | Code review; the unit test covers only inline styles. Confidence: high. |
| Recommended fix | Add the tag block, U+FE00–FE0F, U+180E, U+034F and line/paragraph separators to `invisible`; parse simple class/ID rules from `<style>` for `display:none`/`visibility:hidden`/zero size; treat font sizes under ~4px, large negative indents and off-screen absolute positions as hidden. |
| Regression test | `html_to_text` drops text hidden by a `<style>` class and `font-size:1px`; `tidy` removes U+E0049. |

### MCP-8 — Mail from a contact never locks, and the assistant can make anyone a contact *(Low, fixed)*

| Field | Content |
| --- | --- |
| ID | MCP-8 |
| Severity | Low — CVSS:3.1/AV:N/AC:H/PR:N/UI:R/S:U/C:N/I:L/A:N (3.1) |
| Component | `crates/uwumail-mcp/src/trust.rs` (`Trust::locks`), `tools/contacts.rs` (`create_contact`, `update_contact`) |
| Attacker & preconditions | A stranger with authenticated, clean mail (any sender with SPF/DKIM for their own domain) who gets into the address book — by the person, by an import, or by the assistant itself (e.g. "save the sender of this mail", or text injected per MCP-2). |
| Impact | `locks()` is `sender == "unknown" \|\| !authenticated \|\| spam != clean` (trust.rs:24-26): a `contact` sender does not lock. `create_contact` with `emails` needs only `mcp:contacts.write`, no yes. [mcp.md](mcp.md) says an address book entry does *not* make an address known; for the lock it does the same thing. Once a contact, the stranger's mails can be read and acted on with no question asked. |
| Evidence | Code review of trust.rs:24-26 and :354-355, contacts.rs:493-502 and :548-565. Confidence: high. |
| Recommended fix | Lock for everything but `known` and `self`; `contact` should stay a display fact. |
| Regression test | `create_contact` for a stranger, then `get_email` of their authenticated mail: `writeLocked` is true. |

### MCP-9 — Invitations and answers the assistant asked for make addresses "written to" *(Low, fixed)*

| Field | Content |
| --- | --- |
| ID | MCP-9 |
| Severity | Low — CVSS:3.1/AV:N/AC:H/PR:N/UI:R/S:U/C:N/I:L/A:N (3.1) |
| Component | `crates/uwumail-smtp/src/submission.rs` (`submit`, `note_written_to_unless_ai`), `crates/uwumail-store/src/mcp.rs` (`note_written_to_unless_ai`) |
| Attacker & preconditions | A stranger who sends an invitation (or gets invited); the person approves the answer or invitation the assistant prepared; the stranger later sends authenticated mail. |
| Impact | "Known" is meant to be gained only by the person writing "not through MCP". Every submission records its recipients unless the Message-ID belongs to an assistant draft (`mcp_draft`). iMIP messages from `respond_to_invitation`, `invite_to_event`, `update_event` and `delete_event` are built by the scheduling code (`scheduling.rs:237-286`) with a fresh Message-ID and go through `submit`, so the organizer or invitees become "written to". With authenticated mail from them they are `known`: later sends to them need only the in-client yes, and their mail no longer locks. The same goes for `send_draft` on a draft the assistant did not write. |
| Evidence | Code review of submission.rs:203-212 and store mcp.rs (`note_written_to_unless_ai`). Confidence: medium — that MCP-initiated scheduling messages carry no marker was inferred from the call chain, not traced through every path. |
| Recommended fix | Carry the origin (`mcp:`/`mcp-approval:` credential) through `CalendarEvent/set` → scheduling → `Submission`, and skip `note_written_to` for it. |
| Regression test | Approve a `respond_to_invitation` to an unknown organizer: `known_address.written_at` stays empty for them. |

### MCP-10 — A shared-mailbox member can make a mail look like the person's own *(Low, fixed)*

| Field | Content |
| --- | --- |
| ID | MCP-10 |
| Severity | Low — CVSS:3.1/AV:N/AC:L/PR:L/UI:R/S:U/C:N/I:L/A:N (3.5) |
| Component | `crates/uwumail-mcp/src/trust.rs` (`assess`) |
| Attacker & preconditions | Another account with the insert right on a folder that is shared with the person and open to the connection. |
| Impact | `assess` calls a mail `self` (and `authenticated`) when its `From` is one of the person's addresses and it was not delivered over SMTP (trust.rs:93, :122) — without asking in whose account it lies. A member who appends (IMAP `APPEND`, JMAP `Email/import`) a mail with the person's address as `From` into the shared folder gets `trust: self`, no warning and no write lock. |
| Evidence | Code review. Confidence: high for the logic; that the member's append path accepts any `From` is the normal IMAP behaviour, not checked here. |
| Recommended fix | `self` without SMTP only for mails in the person's own account; in shared accounts require `authenticated` like everyone else (else `unknown`). |
| Regression test | A mail appended by another member into a shared folder with `From:` the person: `trust.sender` is `unknown` and `get_email` locks. |

### MCP-11 — Hidden folders are a deny list: new folders and subfolders are visible *(Low, partly fixed)*

| Field | Content |
| --- | --- |
| ID | MCP-11 |
| Severity | Low — CVSS:3.1/AV:N/AC:H/PR:L/UI:N/S:U/C:L/I:N/A:N (3.1) |
| Component | `crates/uwumail-mcp/src/view.rs` (`mailbox_visible`), `crates/uwumail-store/src/mcp.rs` (`McpFolders`) |
| Attacker & preconditions | Any connection; the person creates a folder (or a Sieve `fileinto :create` does) after setting the connection up, or files under a hidden folder. |
| Impact | The connection stores only the folders it does *not* see (`hidden`), and `mailbox_visible` is `!hidden.contains` (view.rs:86-91). A folder made later is visible to every connection, also a subfolder of a hidden folder ("Private/Medical" under a hidden "Private"). [mcp.md](mcp.md) says the assistant sees "only the folders chosen for the connection". The same holds for shared mailboxes: a newly shared owner is `same` by default. |
| Evidence | Code review. Confidence: high. |
| Recommended fix | Treat descendants of a hidden folder as hidden; keep new folders hidden until the person opens them (or store an allow list), and say so in the portal. |
| Regression test | Hide "Private", create "Private/Sub" with a mail: `list_mailboxes` and `search_mail` don't show it. |

### MCP-12 — Approvals and undo are not checked again at the time they run *(Low, fixed)*

| Field | Content |
| --- | --- |
| ID | MCP-12 |
| Severity | Low — CVSS:3.1/AV:N/AC:H/PR:L/UI:R/S:U/C:N/I:L/A:L (3.7) |
| Component | `crates/uwumail-jmap/src/mcp.rs` (`decide`, `still_bound`); `tools/mail.rs` (`delete_emails`, `empty_trash`, `undo_moved`); `tools/undo.rs` |
| Attacker & preconditions | A connection that asked for an approval; the person changes things before saying yes. |
| Impact | Only `send` binds to content. `empty_trash` stores the ids found when asked — up to 5,000, of which only the first 100 are listed in `details` (mail.rs:1515-1523) — and destroys them on yes even if the person has moved some back out of Trash meanwhile. Deletes and calendar actions have `bind: []`. `decide` checks `mcp_allowed` but not that the connection still has the scope, or that a shared mailbox is still writable for it (mcp.rs:113-121); removing a scope doesn't lapse pending approvals (only disconnecting does). `undo_moved`/`undo_keywords` write into shared accounts without `view.may_write` (mail.rs:1559-1580). Every case needs a deliberate yes or an undo by the person or the connection, hence Low. |
| Evidence | Code review. Confidence: high. |
| Recommended fix | Bind delete and emptyTrash approvals to the mails' current mailboxes (still in Trash, still visible) and skip or fail the rest; list every mail or say clearly how many are not listed; re-check scope and shared-mailbox access in `decide` (and lapse pending approvals when scopes shrink); check `may_write` in undo. |
| Regression test | Ask `empty_trash`, move one mail back to Inbox, approve: that mail survives (or the approval becomes `changed`). |

### MCP-13 — The write-lock question and the push name too little *(Informational, fixed)*

| Field | Content |
| --- | --- |
| ID | MCP-13 |
| Severity | Informational — no direct impact |
| Component | `crates/uwumail-mcp/src/tools/mod.rs` (`call`), `tools/summary.rs` (`text`) |
| Attacker & preconditions | — |
| Impact | In a locked session the person is asked "Claude wants to make or change a mail rule. … Allow?" (mod.rs:520-535): no rule text, no target folder, no recipients — they say yes to something they can't see, which is where MCP-1 and MCP-4 would slip through. The push summary cuts `{to}` and `{subject}` at 120 characters (summary.rs:9), so a long recipient list hides its tail in the notification (the approval page shows all). |
| Evidence | Code review. |
| Recommended fix | Let each changing tool supply a one-line description of the change for the question (the rule's `describe()`, the folder, the recipients); end a cut `{to}` with "and N more". |
| Regression test | The elicitation for `set_mail_rule` in a locked session contains the rule's description. |

### MCP-14 — `initialize` and the other unmetered methods have no rate limit *(Informational, fixed)*

| Field | Content |
| --- | --- |
| ID | MCP-14 |
| Severity | Informational — CVSS:3.1/AV:N/AC:L/PR:L/UI:N/S:U/C:N/I:N/A:L (4.3 if counted) |
| Component | `crates/uwumail-mcp/src/rpc.rs` (`post`, `initialize`) |
| Attacker & preconditions | A token holder. |
| Impact | Only `tools/call`, `resources/read` and `prompts/get` are counted (rpc.rs:98). `initialize` writes to the database and loads the view each time; `tools/list`, `resources/list`, `ping` are free. Sessions are capped at 20 per connection, so memory is bounded; the cost is database work at the token holder's pace. |
| Evidence | Code review. |
| Recommended fix | Count every authenticated request against the per-connection limit (with a little headroom for `initialize`). |
| Regression test | 61 `initialize` calls in a minute: the last is refused. |

## Fixes

All on `feat/mcp-endpoint`, before 0.42.0; the tests are in `crates/uwumail-mcp/tests/integration/`
(`audit_mail.rs`, `audit_rules.rs`, `audit_calendar.rs`) and the unit tests of `content.rs`,
`rules.rs` and `summary.rs`.

- **MCP-1:** `setflag` is refused (`rule_not_allowed`); every assistant block is wrapped in
  `if not hasflag "$notforai"`, with `imap4flags` always required. In `View::visible` deny wins: a
  mail in any hidden folder of the own account is hidden, also when it lies in a visible one.
- **MCP-2:** search previews are made from the same body pipeline as `get_email` (the HTML, hidden
  text out, `tidy`), from at most 64 KiB; subjects go through `tidy`.
- **MCP-3:** showing an event written by someone else who is not `known` locks the session
  (`get_event`, `search_events`, the `today` and `week` resources, which now also carry
  `_meta.uwumail/writeLocked`). *Limit:* the server keeps no record of whether an invitation mail
  was authenticated, so a forged invitation from a known address does not lock.
- **MCP-4:** the approval for a changed event shows the event as it will be and
  `details.changes` (`property`, `old`, `new`); the push names the new title. Invite, respond,
  cancel and update approvals are bound to the event's ETag: a change before the yes gives
  `changed`.
- **MCP-5:** folder counts come from the store, without *Not for AI* threads and mails in hidden
  folders (`mcp_visible_counts`); `threadSize` counts visible mails only; `mailboxIds` lists visible
  folders only; `empty_trash` tells the assistant no number; `list_mail_rules` never shows the
  person's own part of the script (only `personHasRules`), and an assistant rule that files into a
  folder the connection doesn't see is shown without its name and Sieve. *Left:* (e), events from a
  *Not for AI* invitation mail, because events keep no link to their mail.
- **MCP-6:** outside the fence only bare addresses; names of sender and recipients are inside it,
  as are the names of shared folders.
- **MCP-7:** `invisible` also removes the Unicode tag block, variation selectors, U+034F, U+180E and
  the line and paragraph separators; hidden text also by `<style>` class and id rules, font sizes
  under 4px, `clip`, `clip-path`, `scale(0)`, large negative indents and off-page positions.
- **MCP-8:** only `known` and `self` don't lock; a contact locks like a stranger.
- **MCP-9:** calendar mail an assistant causes (directly or through an approval) runs inside
  `scheduling::by_assistant` and doesn't note its recipients as written to.
- **MCP-10:** without SMTP, `self` only for mail in the person's own account; in a shared one the
  sender must be authenticated.
- **MCP-11:** folders below a hidden folder are hidden at any depth. *Left:* a folder made after
  the connection is visible until the person hides it; a clean fix needs an allow list (schema
  change), noted in [mcp.md](mcp.md).
- **MCP-12:** delete and empty-Trash approvals are bound to each mail's folder
  (`{account, email, inMailbox}`): a mail moved meanwhile ends the approval as `changed`. When the
  person says yes, `decide` checks again that the connection still exists, still has the kind's
  scope, the area's protocol is still on, and that a shared account is still `same` for it;
  otherwise `failed` with `scope_removed`. Undo in a shared account checks `may_write`. Pending
  approvals still don't lapse by themselves when scopes shrink; they fail at the yes.
- **MCP-13:** the question in a locked session shows the call's arguments (up to 600 characters);
  the push shortens a long recipient list with "+N".
- **MCP-14:** `initialize` and the other unmetered methods have their own budget, twice the calls
  per minute.

While fixing, the tool futures were found too large for a 2 MiB thread stack in debug builds; each
tool area's future is now boxed.

## What held up

- **Approvals can't be smuggled.** Every approval's `action` is built on the server with fixed
  method names (`EmailSubmission/set`, `Email/set` destroy, `CalendarEvent/set`,
  `VacationResponse/set`, `ContactEntry/set`) and account ids taken from the view, never from
  arguments; no tool passes a method name or `accountId` through. `McpApproval/set` is not reachable
  from MCP, accepts only `status`, and `decide` takes the approval first ("pending → approved") so a
  double yes runs nothing twice. Pending approvals lapse when a connection is disconnected.
- **Send approvals are bound to the blob.** `details` (sender, every recipient with `known`, the whole
  text, attachments) come from the same stored draft whose blob is in `bind`; any change gives
  `changed` (`still_bound`). The envelope comes from that draft's headers. Bcc, shared mailboxes,
  aliases and masked senders always need the approval in UwUMail. The vacation approval shows the
  whole patch.
- **Tokens.** 32 characters from a 31-letter alphabet with rejection sampling (~158 bits), stored as
  SHA-256 and looked up by hash (no timing side channel), app-password scope `mcp` which IMAP, SMTP,
  JMAP and DAV refuse; connections end after the idle period; the admin and person switches are
  checked on every request.
- **Sessions.** 192-bit random ids, bound to the connection on every request (`session_of`);
  `Last-Event-ID` replays only that session's notifications, which never carry content; elicitation
  answers are matched by id inside the session only, so they can't be routed to another connection.
- **Browser.** `Origin`, when sent, must equal the server's own origin (DNS rebinding); `/mcp` sends
  no CORS headers and needs a Bearer token, which a cross-origin page can't attach without a
  preflight. The portal routes use the existing session with `SameSite=Strict`, CSRF token, and
  password confirmation for new tokens.
- **Another account.** All reads and writes run in-process through JMAP as the person, so the
  person's rights cap everything; shared mailboxes are filtered per connection (`off`, `read`,
  `same`) in front of that. Undo entries come from the server's own activity log, filtered by
  account and connection, never from the client.
- ***Not for AI* case and thread.** The store lower-cases keywords on every write, so `$NotForAI`
  can't dodge the check; a thread is barred as a whole in search, `get_thread`, targets of changing
  tools, attachments and the part resource. Labels and rules refuse the keyword in any case.
- **Sieve generation.** Values are quoted with `\` and `"` escaped, control characters and `${`
  refused, header names restricted to letters, digits and `-`, `fileinto` only into visible own
  folders by `:mailboxid`, forbidden actions refused, and the result is checked by the engine before
  saving. An assistant can't forge or move another connection's block markers.
- **The fence.** A random 48-bit tag per answer, the tag replaced inside the text, attribute values
  stripped of quotes and angle brackets: mail text can't close it.
- **Write lock on parts.** `get_attachment` as text or image, and `resources/read` of a part, lock
  like reading the mail; prompts and resources change nothing.
- **Body limit** of 1 MiB, no JSON-RPC batches, 50 subscriptions per session, 20 sessions per
  connection.
- **Activity log** keeps tool, ids, result and lock state; content only in undo data, which is
  cleared after 7 days.

## What could not be tested, and why

- **Nothing ran for the review.** The repository was read only — no build, no tests, no live
  instance. The fixes were then checked with the integration test client (see [Fixes](#fixes)), not
  against a live instance.
- **mail-parser and sieve-rs** were not read; their behaviour (`body_preview`, imap4flags) is taken
  from their documentation and the server's own tests.
- **OAuth** for MCP is not built yet ("What differs from this plan"); resource indicators and client
  metadata need their own review when they come.
- **The portal** (`routes/mcp.rs`) was reviewed in its current state; it may still change.
