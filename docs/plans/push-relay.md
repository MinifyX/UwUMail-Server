# Push-Relay für iOS/macOS (Entwurf)

Stand: Entwurf vom 12.12.2026. Nichts gebaut. Offene Entscheidungen stehen am Ende.

## Ziel

Selbst gehostete UwUMail-Server sollen die iPhone- (später Mac-) App wecken können, ohne
Minis APNs-Schlüssel zu kennen. Heute weckt iOS die App nur per `BGAppRefreshTask`, wann iOS
will (Client `docs/ios.md`). Android läuft schon über UnifiedPush.

## Kernidee: das Relay ist ein ganz normaler Web-Push-Dienst

Der Server kann bereits alles, was er braucht: JMAP `PushSubscription`, Web Push (RFC 8030),
verschlüsselt für das Gerät (RFC 8291) und per VAPID signiert (`docs/jmap-push.md`). Für
den Server ist ein UnifiedPush-Verteiler nur eine `https://…`-Adresse auf Port 443.

Das Relay spielt genau so eine Adresse. Es nimmt Web-Push-POSTs an und reicht sie an APNs
weiter. Damit:

- **Server: keine Änderung nötig.** Jede UwUMail-Version ab 0.14 funktioniert sofort.
- **Client-Core: keine Änderung nötig.** `jmap_push.rs` bekommt ein `Endpoint` (URL + Schlüssel)
  von der Plattform, wie unter Android. Neu ist nur der iOS-Teil, der dieses `Endpoint` liefert.
- **Relay: zustandslos.** Kein Gerätespeicher, keine Datenbank.

```
iPhone ──(1) APNs-Token + VAPID-Key des Servers──▶ Relay ──▶ versiegelte Endpoint-URL
iPhone ──(2) PushSubscription/set {url, keys}─────▶ eigener UwUMail-Server
Server ──(3) Web Push (verschlüsselt, VAPID)──────▶ Relay ──(4) APNs──▶ iPhone (NSE)
iPhone ──(5) holt Neues selbst über JMAP─────────▶ eigener UwUMail-Server
```

## 1. Registrierung

1. App holt beim Start den APNs-Token (`registerForRemoteNotifications`).
2. Pro Konto auf einem Server mit `urn:ietf:params:jmap:webpush-vapid`:
   `POST https://<relay>/v1/register`
   ```json
   { "token": "<apns hex>", "env": "production", "app": "ios",
     "vapid": "<applicationServerKey des Servers, base64url>" }
   ```
3. Relay antwortet `{ "url": "https://<relay>/v1/p/<blob>" }`. `blob` = AES-256-GCM mit
   dem Relay-Schlüssel über `{ver, key_id, env, app, apns_token, vapid_pub, created}`
   (rund 180 Zeichen base64url). Nur das Relay kann ihn lesen.
4. App erzeugt selbst die Web-Push-Schlüssel (P-256 + 16 Byte auth), legt sie in die
   Keychain-Gruppe, die App und Notification Service Extension (NSE) teilen, und gibt
   `Endpoint { url, p256dh, auth }` an den Core. Ab da läuft alles wie unter Android:
   Abo anlegen, `PushVerification`, verlängern.
5. Ändert sich der APNs-Token (Backup-Wiederherstellung) oder der VAPID-Schlüssel des
   Servers, registriert die App neu und ersetzt das Abo.

## 2. Bindung und Missbrauchsschutz

- **Nur der eigene Server darf pushen.** Der Blob enthält den VAPID-Schlüssel, den die App
  aus der Session ihres Servers kennt. Das Relay prüft bei jedem Push die VAPID-Signatur
  (`Authorization: vapid t=…, k=…`) gegen genau diesen Schlüssel und `aud` gegen die eigene
  Origin. Wer nur die URL kennt, kann nichts schicken.
- **Nur unsere App.** Das APNs-Topic ist im Relay fest (Bundle-ID), `app` wählt nur zwischen
  ihnen. Ein fremdes Token schlägt bei Apple fehl.
- **App Attest: nicht in Version 1.** Ein Angreifer, der sich Endpoints holt, kann damit nur
  Geräte anpushen, deren Token er schon hat, und braucht dann noch einen passenden VAPID-Schlüssel.
  Registrierung kostet das Relay nichts (zustandslos). Nachrüstbar, falls Missbrauch auftaucht.
- **Rate-Limits** (im Speicher, gehen beim Neustart verloren, das ist ok):
  - `/register`: 30 pro IP und Stunde.
  - Push: pro Blob 1/5 s Burst 10, 2000/Tag; pro Quell-IP 50/s. Der Server schickt ohnehin
    höchstens alle 5 s einmal pro Abo.
  - Über dem Limit `429` → Server macht seinen Backoff (bis 1 h).
- **Größe:** Body höchstens 4096 Byte (wie der Server sendet).
- **Schlüsselwechsel:** `key_id` im Blob; alter Schlüssel bleibt 30 Tage zum Entschlüsseln.
  Abos leben ohnehin höchstens 7 Tage und werden täglich erneuert.

## 3. Payload

Der Server schickt `aes128gcm`-Ciphertext (App hat `keys` angegeben). Das Relay kann ihn nicht
lesen und reicht ihn durch:

```json
{ "aps": { "alert": { "loc-key": "PUSH_NEW" }, "mutable-content": 1, "sound": "default" },
  "wp": "<Ciphertext, base64url>" }
```

- **NSE entschlüsselt** (CryptoKit: ECDH P-256, HKDF, AES-128-GCM, rund 150 Zeilen Swift).
  - `StateChange` mit `EmailDelivery` → Stufe 1: „Neue Mail · <Kontoname>“ (Name aus der
    App-Gruppe, kein Netz). Stufe 2: NSE holt Absender + Betreff selbst per JMAP (Zugang aus der
    geteilten Keychain, Zeitlimit ~5 s, sonst Stufe 1).
  - `CalendarAlert`, `VerificationCode`, `NewsNotification`: Text aus dem entschlüsselten Inhalt.
  - `PushVerification`: NSE gibt den Code an die App-Gruppe; die App schickt ihn beim nächsten
    Start/Refresh zurück. Damit die Bestätigung nicht auf einen App-Start wartet, sendet die NSE
    ihn direkt per `PushSubscription/set` (gleicher JMAP-Zugang wie Stufe 2).
- **iOS zeigt jede Alert-Push an** (eine NSE darf sie ohne Sonder-Entitlement nicht verwerfen).
  Deshalb abonniert die App nur Typen, die eine Mitteilung wert sind: `EmailDelivery`,
  `CalendarAlert`, `VerificationCode`, optional `NewsNotification`. Für `PushVerification`
  zeigt die NSE eine stille Mitteilung („Mitteilungen eingerichtet“) einmalig je Konto, oder
  `loc-key` bleibt leer und die Mitteilung wird sofort entfernt (siehe offene Fragen).
- **Zu groß:** base64 bläht um 4/3 auf, APNs nimmt 4096 Byte. Ist der Ciphertext > 2800 Byte,
  schickt das Relay ohne `wp`; die NSE holt dann selbst (Stufe 2) oder zeigt den generischen Text.
- **Header-Abbildung:** `TTL` → `apns-expiration`, `Urgency: high` → `apns-priority: 10`, sonst
  `5`, `Topic` → `apns-collapse-id`, `apns-push-type: alert`.
- **Antworten an den Server:** APNs `410 Unregistered` / `400 BadDeviceToken` → Relay `410`
  (Server löscht das Abo, ist schon so gebaut). APNs `429`/`5xx`/Timeout → `503`
  (Server macht Backoff). VAPID falsch → `401`, Blob kaputt → `404`.

## 4. Datenschutz

| Wer | sieht | sieht nicht |
| --- | --- | --- |
| Relay | APNs-Token (im Blob), IP und Hostname (VAPID `sub`) des Servers, Zeitpunkt, Größe | Inhalt, Absender, Betreff, Konto |
| Apple | Token, Zeitpunkt, Ciphertext | Inhalt, welcher Server |
| Server | nur die Relay-URL | APNs-Token |

- Dass das Relay Server ↔ Gerät zuordnen kann, lässt sich nicht verhindern: der Server ruft das
  Relay direkt auf. Gegenmittel: **keine Logs von Tokens, Blobs oder IPs**, nur Zähler
  (Pushes, Fehler je APNs-Grund). Rate-Limit-Tabellen nur im RAM mit gehashtem Blob.
- PRIVACY.md des Clients ändern: „Unter iOS wird kein Push-Dienst genutzt“ wird zu einem
  optionalen Abschnitt (Relay + APNs, was jeweils sichtbar ist). App Store Privacy Label:
  „Gerätekennung, nicht verknüpft, nicht zum Tracking“.
- Push unter iOS als **Schalter pro Konto, Standard an** (Background Refresh bleibt als Fallback).

## 5. Betrieb

- Ein Rust-Binary (axum + reqwest HTTP/2 + `p256`/`aes-gcm`), Docker-Image, ~10 MB RAM.
- APNs per Token-Auth (`.p8`-Schlüssel aus Team 7N8YX2CL7J, „Apple Push Notifications service“,
  läuft nicht ab, ein Schlüssel für alle Apps). JWT ES256, alle 40 min neu.
- **Hosting:** mfxdocker2 wie damals UwUSpamNet (`/opt/uwupush`, DMZ-IP, Caddy-Block),
  Name z. B. `push.minifyx.de`. Ausgehend braucht es `api.push.apple.com:443`.
- **Secrets:** `.p8` + Relay-Schlüssel in `.env` auf dem Host, Backup auf NAS DevKeys.
  Verliert man den Relay-Schlüssel, registrieren alle Apps beim nächsten Start neu (kein Drama).
- Health: `/healthz`, Monitor in UwUStatus, Metriken für Grafana (Pushes/min, APNs-Fehler).

## 6. Ausfälle

- Relay weg: Server bekommt keine Antwort → Backoff 30 s … 1 h. Nach 20 Fehlschlägen (~14 h)
  löscht der Server das Abo; die App legt beim nächsten Start/Refresh ein neues an.
  Background Refresh läuft weiter, Mails kommen also nur später.
- APNs weg: Relay antwortet `503`, gleiches Verhalten.
- App gelöscht: APNs `410` → Server löscht das Abo.

## 7. Kosten

APNs kostet nichts, der Developer-Account besteht. Strom/Platz auf mfxdocker2 vernachlässigbar.
Hauptkosten sind Bauzeit (unten).

## 8. Umfang je Repo

| Repo | Arbeit | Größe |
| --- | --- | --- |
| **Relay** (neu) | `/v1/register`, `/v1/p/{blob}`, VAPID-Prüfung, Blob-Krypto, APNs-Client, Limits, Tests mit Fake-APNs, Dockerfile, CI | ~800 Zeilen + Tests, 1–2 Tage |
| **UwUMail-Client** | iOS: Push-Capability + `aps-environment`, Token holen (eigenes Swift wie `ios_refresh.rs`, kein Fremd-Plugin), Register-Aufruf, Schlüssel in Keychain-Gruppe, `Endpoint` an den Core; neues NSE-Target (Entschlüsseln, Stufe 1); CI-Signing für zweites Target; PRIVACY.md; Schalter pro Konto | 2–3 Tage |
| | Stufe 2 (Absender/Betreff in der NSE) | +1–2 Tage |
| | macOS (MAS-Build): gleiche Bausteine | +1 Tag |
| **UwUMail-Server** | nichts Pflicht. Optional: Doku `docs/jmap-push.md` um Abschnitt „iOS über das UwUMail-Relay“ | Doku |
| **Webmail** | nichts | – |

## Offene Entscheidungen (mit Empfehlung)

1. **Wo liegt der Relay-Code?** Empfehlung: eigenes kleines Repo `MinifyX/UwUPush-Relay`
   (eigener Release-Takt, eigenes Image). Alternative: Crate im Server-Workspace.
2. **Domain + Cloudflare:** Empfehlung `push.minifyx.de` **ohne** Cloudflare-Proxy (graue Wolke,
   Zertifikat über Caddy), damit kein Dritter Server-IPs und Zeitpunkte sieht.
3. **Was zeigt die Mitteilung?** Empfehlung: Stufe 1 (generisch + Kontoname) zuerst, Stufe 2
   (Absender + Betreff) direkt danach, abschaltbar wie unter Android.
4. **macOS:** Empfehlung: später. Der Mac-Client läuft meist ohnehin und hält EventSource offen.
5. **Andere JMAP-Server** (z. B. Stalwart mit Web Push) dürfen das Relay mitbenutzen?
   Empfehlung: ja, kostet nichts extra, die VAPID-Bindung reicht als Schutz.
6. **`PushVerification`-Mitteilung:** Empfehlung: NSE bestätigt selbst und ersetzt die Mitteilung
   durch „Push für <Konto> ist an“ (einmal je Konto, alle 7 Tage gibt es keine neue, weil
   Verlängern keine Verifikation auslöst).
