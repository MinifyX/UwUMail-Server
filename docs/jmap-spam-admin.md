# JMAP extension: spam filter for admins

UwUMail Server lets server admins look after the spam filter from the UwUMail
apps: the server's and the domains' rules (allowed and blocked senders, word
lists), the rule check and the settings of *Server → Spamfilter →
Einstellungen*. It is the same data, validation and change log as the portal;
see [spam-filter.md](spam-filter.md) for what the rules do and
[jmap-senders.md](jmap-senders.md) for a person's own list.

## Capability

`urn:uwumail:jmap:spamadmin` is in the session only for an account with the
admin role that logged in fully (account password, webmail session or an OAuth
sign-in), never with an app password: in `capabilities` (an empty object), in `primaryAccounts` and in
the account's `accountCapabilities`:

```json
"urn:uwumail:jmap:spamadmin": { "maxEntries": 10000, "settings": true }
```

| Field | |
| --- | --- |
| `maxEntries` | entries one server or domain sender list may hold |
| `settings` | whether this server has settings that can be changed (`SpamSettings/*`); `false` without a config file the portal can change |

A client shows its spam filter pages only when the capability is there. Every
method below answers `forbidden` for anyone who is not an admin, and for an
admin calling it on someone else's (shared) account; it is checked on every
call, not only in the session. App passwords get `forbidden` too: they are kept
on devices and may leak, and the server's spam filter is not theirs to change.
An admin's own sender list (`SenderList`) works with any credential.

## SpamRule

One rule of the server's or a domain's list. People's own entries are not
`SpamRule`s (they are under `SenderList`), but they are part of
`SpamRule/findings`.

| Property | Type | |
| --- | --- | --- |
| `id` | `Id` | immutable, server-set: `l<n>` for senders (the same ids as `SenderList`), `o<n>` for words |
| `type` | `String` | `sender` or `word`; immutable, `sender` when left out on create |
| `list` | `String` | senders: `allow` or `block` (`block` when left out); words: always `points`, left out on create and update |
| `kind` | `String` | senders: `ip`, `host`, `address`, `domain` or `pattern`, guessed from `value` when left out; words: `word` or `regex`, server-set |
| `value` | `String` | stored normalized like in the portal |
| `note` | `String` | free text |
| `points` | `Number\|null` | words only: points per match, `null` for the default 2.5 |
| `scope` | `String` | `server` or `domain:<name>`, one of this server's domains |
| `expiresAt` | `Int\|null` | seconds since 1970; must lie in the future when set |
| `hits` | `Int` | server-set: how often the rule matched |
| `lastHitAt` | `Int\|null` | server-set |
| `createdAt` | `Int` | server-set |
| `createdBy` | `String` | server-set: who added it |

### SpamRule/get

Standard `/get` (RFC 8620, section 5.1), but `ids` is required: `null` gives
`requestTooLarge`; use `SpamRule/query` to find ids. A person's entry is in
`notFound`. The `state` is a fingerprint of all server and domain rules, so it
changes with every change to them.

### SpamRule/query

Standard `/query` (RFC 8620, section 5.5) without `queryChanges`; at most 1000
ids per call (`limit`, `position`, `anchor` as usual).

| Filter | |
| --- | --- |
| `scope` | `all` (default: server and every domain), `server`, `domains` or `domain:<name>` |
| `list` | array of `allow`, `block`, `points` |
| `kind` | array of kinds |
| `text` | part of `value`, `note` or the domain's name |
| `hasFinding` | `true`: only rules the rule check has a hint for; `false`: only rules without |

Sort by one of `value` (default), `createdAt`, `hits`, `lastHitAt`,
`expiresAt`; `isAscending` defaults to `true`. Anything else gives
`unsupportedFilter` or `unsupportedSort`.

### SpamRule/set

Standard `/set` (RFC 8620, section 5.3) with `create`, `update` and `destroy`.
`ifInState` works with the state above. `created` returns `id`, `kind`,
`value` and `createdAt`. An update can change `value`, `list`, `kind`, `note`,
`points`, `expiresAt` (`null` removes it) and `scope`, not `type`. A scope of
`account:…` is refused: people's lists are theirs.

Errors in `notCreated` / `notUpdated` / `notDestroyed`:

| `type` | When |
| --- | --- |
| `invalidProperties` | a property has an unknown value, `value` is missing, or `scope` is not `server` or `domain:<one of this server's domains>` |
| `ruleInvalid` | `expiresAt` is not in the future |
| `senderInvalid`, `senderListed`, `senderListFull` | as for `SenderList/set` |
| `wordInvalid` | the word or expression cannot be used (empty, an expression that matches nothing but the empty text, unsupported syntax) |
| `wordListed` | the word is already on that list |
| `notFound` | no server or domain rule with this id |

Every create and update goes into the change log as `spam.ruleAdd` or
`spam.ruleChange` with the value as target, a destroy as one `spam.ruleBulk`
entry with the number of rules, the same as from the portal.

```json
["SpamRule/set", {
  "accountId": "a1",
  "create": {
    "k1": { "list": "block", "value": "spam.example.com", "scope": "domain:example.org" },
    "k2": { "type": "word", "value": "casino", "points": 3, "scope": "server" }
  },
  "destroy": ["l17"]
}, "0"]
```

### SpamRule/findings

Everything the rule check ([spam-filter.md](spam-filter.md#rule-check)) finds
over all scopes, people's own lists included. Arguments: `accountId`.

```json
["SpamRule/findings", { "accountId": "a1", "findings": [{
  "kind": "redundant",
  "id": "l12",
  "other": { "id": "l3", "type": "sender", "list": "allow", "kind": "domain",
             "value": "example.com", "scope": "server" },
  "full": null,
  "wins": null
}] }, "0"]
```

| Field | |
| --- | --- |
| `kind` | `redundant` (another rule covers it), `ineffective` (an allow a server or domain block overrides completely), `conflict` (an allow and a block in one list where one holds the other and the wider one decides; rules that only meet on made-up addresses, like `*-nl*` and `*@example.org`, are not reported) or `duplicate` (the same rule twice in one list; the only kind for words) |
| `id` | the rule the finding is about, `l<n>` or `o<n>`; a person's entry has an `l` id too |
| `other` | the rule it is about to, with `id`, `type`, `list`, `kind`, `value` and `scope` (`server`, `domain:<name>` or `account:<login>`) |
| `full` | `ineffective` only: always `true` (partial overrides are not reported); `null` otherwise |
| `wins` | `conflict` only: whether the rule `id` decides where the two overlap; `null` otherwise |

A rule can have several findings. `redundant` and `duplicate` rules can be
destroyed without changing what happens to any message; that is what the
portal's *Aufräumen* does.

### SpamRule/check

What the rule check would say about a rule before it is created or changed.
Arguments: `accountId`, `rule` (an object like in `SpamRule/set` create) and
optionally `except`, the id of the rule about to be changed, which is left out
of the check. The response holds `kind` and `value` in their stored form and
`findings` as above, with `id: null`. A rule `SpamRule/set` would refuse gives
`invalidArguments`.

```json
["SpamRule/check", {
  "accountId": "a1",
  "rule": { "list": "allow", "value": "News@Example.com", "scope": "server" },
  "except": "l12"
}, "0"]
```

## SpamSettings

One object with the id `singleton`; its properties are the setting keys of the
portal's *Spamfilter → Einstellungen* tab, with the values the server runs
with:

`spam.enabled`, `spam.blocklists`, `spam.uri_blocklists`, `spam.bayes`,
`spam.junk_score`, `spam.greylist_score`, `spam.greylist_delay_secs`,
`spam.greylist_hold`, `spam.reject_score`, `spam.traps`,
`smtp.verify_senders`, `smtp.enforce_dmarc_reject`.

[spam-filter.md](spam-filter.md#settings) says what each does.

### SpamSettings/get

Standard `/get`; `ids` and `properties` are ignored, `list` always holds the
one object. Two more fields in the response:

| Field | |
| --- | --- |
| `locked` | keys the config file sets; they cannot be changed here |
| `specs` | per key its `type` (`bool`, `integer`, `decimal`, `list`) and, for numbers, `min` and `max` |

On a server without changeable settings (`settings: false` above) both
methods answer `accountNotSupportedByMethod`.

### SpamSettings/set

Standard `/set` with `update` of `singleton` only; `create` and `destroy`
give `singleton`. A patch sets keys to new values; all of them are checked
together and saved at once, or none.

| `type` in `notUpdated` | When |
| --- | --- |
| `invalidProperties` | a key that is not one of the above, or a value of the wrong type or out of range |
| `settingLocked` | the config file sets the key |
| `settingsInvalid` | the values do not fit together |
| `notFound` | an id other than `singleton` |

A change goes into the change log as `settings.update` with the changed keys,
like from the portal, and takes effect right away.

```json
["SpamSettings/set", {
  "accountId": "a1",
  "update": { "singleton": { "spam.junk_score": 7.5, "spam.greylist_hold": true } }
}, "0"]
```
