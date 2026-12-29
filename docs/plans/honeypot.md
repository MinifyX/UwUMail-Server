# Plan: Honeypot (Spamfallen und Fake-Postfach)

Dritter Teil des Releases mit PRM und SpamNet-Entfernung.
Branch `feat/honeypot`, Migrationen ab **0107** (0103 = SpamNet-Entfernung, 0104–0106 = PRM).
Die Entscheidungen hat Lorin am 06.12.2026 getroffen. Offenes steht unter [Offene Punkte](#offene-punkte).

Teile:

- **A. Spamfallen:** Adressen, die nur Spammer anschreiben. Was dort ankommt, wird gelernt und gesperrt.
- **B. Login-Honeypot:** Lockvogel-Konten und Köder-Zugangsdaten führen in ein Fake-Postfach. Jeder Schritt dort wird protokolliert.

Wichtigste Eigenschaft: **Isolation.** Aus dem Fake-Postfach ist es baulich unmöglich, echte Daten zu
lesen, Mail nach außen zu schicken oder den Server für Verstärkung oder DoS zu missbrauchen.

---

## A. Spamfallen

Das gibt es schon:

- Einstellung `spam.traps`
- `Recipient{trap}` in `inbound.rs`
- Bayes lernt Spam, die Mail landet als Junk
- kein Greylisting, Annahme mit 250 (S-17, S-33, `docs/spam-filter.md`)

Neu:

1. **Sperrliste mit Ablauf** (Tabelle `trap_blocks`)
   - Jede Mail an eine Falle trägt Folgendes ein:
     - die Absender-IP (Netz nach `limiter::key`)
     - die Domain aus `MAIL FROM` und `From`
     - die Domains der Links im Text
     - den Digest des normalisierten Textes
   - Jeder Eintrag läuft nach 30 Tagen ab. Jeder neue Treffer verlängert ihn.
   - Zeit wird injiziert (`at`-Parameter), damit sich der Ablauf testen lässt.
2. **Nutzung im Filter**
   - Ein Treffer auf der Sperrliste zählt wie ein starker Listentreffer: Junk, kein Reject.
   - Die Sperrliste wirkt nur auf eingehende Mail von außen.
3. **Nie sperren**
   - Domains großer Freemailer bleiben ungesperrt, damit nicht alle Gmail-Nutzer gesperrt werden. Gesperrt wird dort nur die exakte Adresse.
   - Absender, die in irgendeinem Adressbuch stehen, werden nie gesperrt und nicht gelernt.
   - Dasselbe gilt für Adressen, die irgendjemand hier schon angeschrieben hat (`sent_recipients` bzw. Gesendet-Ordner).
   - Die Prüfung läuft beim Eintragen und noch einmal beim Abgleich.
4. **Kein Catch-All:** Eine Falle ist eine exakte Adresse. Muster, `*@` und ganze Domains werden abgelehnt.
5. **Verwaltung im Portal** (nur Admin)
   - Fallen anlegen und löschen.
   - Treffer je Falle anzeigen.
   - Die Sperrliste mit Ablauf anzeigen, einzelne Einträge löschen.

Teil A rebased vorher auf `chore/remove-spamnet`, weil dort der Spamfilter umgebaut wird.

## B. Login-Honeypot

### Auslöser

Nur zwei Fälle führen ins Fake-Postfach. **Nie ein echtes Konto.**

1. **Lockvogel-Konto** (`honeypot_decoys`)
   - Eine Adresse, die es hier nicht gibt, z. B. `admin@`, `test@`, `info@` oder eine eigene.
   - Jedes Passwort geht.
2. **Köder-Zugangsdaten** (`honeypot_baits`)
   - Login und Passwort, die das Portal erzeugt. Man streut sie z. B. in ein altes Backup oder in eine Konfigurationsdatei.
   - Nur genau dieses Passwort geht.

Absicherung, dass es nie ein echtes Konto trifft:

- Beim Anlegen lehnt der Server jeden Login ab, den es als Konto, Adresse oder Alias gibt.
- Beim Login prüft der Server zuerst die echten Konten. Der Honeypot kommt nur im Zweig „kein solches Konto“ dran.
- Er prüft dort zusätzlich die Adressen. Ein inzwischen angelegtes echtes Konto oder ein Alias macht den Lockvogel wirkungslos.

### Zugänge

- **IMAP**
- **SMTP-AUTH (Submission)**
  - Der Login klappt.
  - `MAIL FROM` geht nur mit der eigenen Adresse.
  - `RCPT` antwortet für jede gültige Adresse mit 250.
  - Nach `DATA` kommt 250 mit erfundener Queue-ID. Die Nachricht wird verworfen und nur protokolliert (Betreff, Anzahl Empfänger, Größe).
- **JMAP und CardDAV/CalDAV**
  - Eine Weiche vor dem HTTP-Router schaut ohne Hashing nach, ob Basic-Auth einen Honeypot-Login nennt.
  - Wenn ja, geht die Anfrage an einen zweiten JMAP/DAV-Router über den Fake-Store.
  - Dieser Router hat `Egress::nowhere()` und kein Senden, keine Termin-Einladungen, kein Push, keine KI und keine Backups.
- **ManageSieve:** abgelehnt wie ein unbekannter Login.
- **Portal und Webmail:** Login abgelehnt wie bisher. Der Webmail-Login ist der Portal-Login. Siehe Offene Punkte.

### Isolation

- **Eigener Store**
  - Der Fake-Store liegt unter `<data>/honeypot/` mit eigener SQLite-Datei und eigenen Blobs.
  - Der Hauptstore öffnet ihn erst beim ersten Honeypot-Login.
  - Kontonummern, Postfächer und Blobs des echten Stores gibt es dort nicht. Kein Code-Pfad im Fake-Store kennt die Haupt-DB.
  - Die Rückverbindung zum Hauptstore ist ein `Weak`-Verweis. Er dient nur zwei Dingen:
    - der Prüfung des Logins (genau ein Hash)
    - dem Schreiben ins Protokoll
- **Kein Versand**
  - Die IMAP-Sitzung tauscht nach dem Login ihren Store gegen den Fake-Store.
  - Die SMTP-Sitzung hat ein `decoy`-Flag und erreicht `queue` nie.
  - Der JMAP-Router des Fake-Stores hat einen Egress, der nichts erreicht, nicht einmal DNS.
  - Hintergrund-Worker wie Queue, Versand später, Push, Erinnerungen, KI und Backups laufen nur über den Hauptstore.
- **Grenzen gegen Missbrauch**
  - höchstens 50 Lockvögel und 50 Köder
  - Quota 10 MB je Fake-Konto
  - höchstens 5 gleichzeitige Fake-Sitzungen je Netz, 50 insgesamt
  - Protokoll höchstens 300 Einträge je Netz und Stunde und höchstens 50.000 Einträge insgesamt; die ältesten fallen weg
  - Texte werden beim Schreiben gekürzt (300 Zeichen) und von Steuerzeichen befreit
  - Das Portal zeigt alles nur als Text.
- **Kein Timing-Orakel**
  - Jeder Login rechnet genau einen Passwort-Hash, ob echtes Konto, unbekannter Login, Lockvogel oder Köder.
  - Die HTTP-Weiche hasht nicht.
- **Brute-Force-Schutz wie sonst**
  - Der Fake-Store teilt den Limiter des Hauptstores.
  - Eine schon gesperrte IP bekommt auch beim Lockvogel „zu viele Versuche“.
  - Ein Login auf einen Lockvogel zählt nicht als unbekannter Login, sonst würde die IP sofort für einen Tag gesperrt und käme nie ins Fake-Postfach.

### Inhalte

- Der Generator liegt in `uwumail-store/src/honeypot/content.rs`. Er hat Vorlagen auf Deutsch und Englisch:
  - Newsletter
  - Rechnungen
  - Kollegen-Mails
  - Gesendete Mails
  - Kontakte
  - Termine
- Ein Seed je Falle (splitmix64) macht den Inhalt deterministisch.
- Die Daten sind relativ zum ersten Login.
- Erzeugt wird erst beim ersten Login. Danach bleibt der Inhalt, wie ihn die Angreifer hinterlassen.
- Domains und Namen stammen nur aus reservierten Bereichen (`example.com/net/org`, `*.example`).
- Ein paar Mails enthalten **Köder-Links** `https://<host>/l/<token>`.
  - Jedes Token ist eindeutig und gehört zu einer Falle.
  - Beim Aufruf gibt es einen Protokolleintrag und Alarm.
  - Jeder Aufruf bekommt dieselbe harmlose Seite, ob das Token existiert oder nicht.

### Reaktion

- **Protokoll** (`honeypot_events`)
  - Felder: Zeit, IP, Login, Protokoll, Client (User-Agent bzw. IMAP `ID`), Art und Detail.
  - Arten:
    - Login
    - IMAP-Befehl
    - JMAP-Methode
    - DAV-Anfrage
    - Sendeversuch
    - Link geöffnet
    - Sperre
- **Alarm**
  - Er läuft über die bestehenden Admin-Warnungen: Art `honeypot`, Stufe Warning.
  - Er ist aktiv, solange es in den letzten 15 Minuten Ereignisse gab.
  - Gemailt wird nur beim Auslösen, deshalb bremst er sich von selbst.
- **Sperre für echte Konten** (`honeypot_blocks`)
  - Beim ersten Honeypot-Login wird das Netz der IP für 30 Tage gesperrt, aber nur für echte Konten.
  - Es gilt für IMAP, SMTP, JMAP, DAV, Bearer und Portal.
  - Ein gesperrter Login bekommt nach dem Hash dieselbe Antwort wie ein falsches Passwort.
  - Das Fake-Postfach bleibt erreichbar.
  - Der Admin kann im Portal entsperren.

### Portal (nur Admin)

Neue Seite „Honeypot“ unter Sicherheit mit vier Bereichen:

1. Lockvögel mit Vorschlägen (`admin@`, `test@`, `info@`, `webmaster@` je Domain, wo frei)
2. Köder mit erzeugtem Passwort, das nur einmal angezeigt wird
3. Protokoll mit Filter nach IP und Login
4. gesperrte IPs mit „Entsperren“

Später kommen die Spamfallen aus Teil A dazu.

## Umsetzung (Reihenfolge)

1. Dieser Plan.
2. `Egress::nowhere()` mit Test.
3. Migration 0107 und `honeypot.rs`:
   - Lockvögel, Köder, Protokoll, Sperren, Tokens
   - `honeypot_login`
   - Fake-Store
   - Content-Generator
4. `MailAuth::Decoy` und Anbindung von IMAP, SMTP, JMAP, DAV und ManageSieve, dazu die Sperre in allen Login-Wegen.
5. HTTP-Weiche, Fake-Router und Route `/l/<token>`.
6. Portal-API und Seite, Locales, Doku `docs/honeypot.md`, CHANGELOG.
7. Teil A, nach dem Rebase auf `chore/remove-spamnet`.

## Stand

- 06.12.: Plan geschrieben.
- 06.12.: Umgesetzt, Schritte 2–7 (Migrationen 0107 Honeypot, 0108 Sperrliste der Fallen).
  Portal-Seite liegt unter Protokolle → Honeypot statt unter Sicherheit. Fallen selbst bleiben
  unter Server → Spamfilter (`spam.traps`, jetzt nur exakte Adressen). Webmail-Lockvogel nicht gebaut.
- 06.12.: Nachlauf: Webmail-Lockvogel (Fake-Sitzung nur im Fake-Store + Speicher, Portal-Middleware
  beantwortet nur Webmail-Aufrufe, Fake-JMAP nimmt das Cookie), JMAP/DAV-Login einmal je 15 min
  geloggt, Fake-SMTP ohne DNS, bestehende Portal-/JMAP-Sitzungen aus gesperrten Netzen werden
  abgewiesen (nicht gelöscht). Fix: IMAP/SMTP/ManageSieve geben `ip:port` weiter, das kannte der
  Honeypot nicht (Lockvogel-Login und Sperre griffen dort nicht). Integrationstests IMAP, SMTP, Webmail.
- 29.12.: Protokoll erweitert: Client auch bei Logins (User-Agent, EHLO-Name, IMAP `ID`), Art des
  versuchten Passworts (nie das Passwort), Land und Netzbetreiber aus einer lokalen Liste (IPtoASN).

## Offene Punkte

- **Webmail:** Fake-Sitzungen leben nur im Speicher und sind nach einem Neustart weg (dann einfach abgemeldet). Unbekannte Portal-Pfade fallen an die echten Handler durch, die keine Sitzung finden.
