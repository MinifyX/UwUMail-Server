# Plan: Space (Notizen, Aufgaben, Planer, Journal)

Stand 20.12.2026. Entscheidungen von Mini, Umsetzung in Phasen (je eigene PRs, Review, Release).

## Ziel

Ein privater Bereich in UwUMail, in dem alle Notizen und Gedanken zusammenkommen: kurz etwas
aufschreiben, die KI macht daraus Aufgaben, Erinnerungen, Termine, Notizen oder Journal-Einträge.
Aufgaben, die nicht heute dran sind, gehen nicht verloren. Verknüpfen mit Menschen, Mails,
Terminen und UwUDocs-Dokumenten nur, wenn man will. Rückblick über ein oder mehrere Jahre per KI.

## Entscheidungen

- **Ort:** UwUMail (Server, Tauri-Client Desktop/iPhone/Android, Webmail). Neuer Bereich „Space“.
- **Sicherheit:** verschlüsselt auf der Platte mit Server-Schlüssel. Der Server kann lesen, damit
  KI, Suche und Erinnerungen jederzeit laufen. App-Sperre (Face ID/PIN) optional in den Apps.
- **KI:** trägt direkt ein und zeigt, was sie gemacht hat, mit Rückgängig. Termine mit anderen
  Menschen nur als Vorschlag. Anbieter: wie der Assistent eingestellt ist, Claude erlaubt (mit dem
  bestehenden Hinweis). Als privat markierte Journal-Einträge liest die KI nie.
- **Erfassen zuerst:** Webmail (ohne eigene Mail-Adresse), Desktop-App, iPhone, Android.
- **Aufgaben** als VTODO in einer eigenen CalDAV-Liste „Space“, damit Apple Erinnerungen,
  Thunderbird usw. beidseitig syncen. Verknüpfungen und KI-Extras nur in UwUMail.
- **Journal:** Stimmung, Fotos (optional aus Immich), Schreibimpulse, Abend-Rückblick – alles
  einzeln schaltbar und in den Voreinstellungen (`quiet`/`balanced`/`all`, wie PRM 2).
- **UwUDocs** bekommt dasselbe Modell (Schlüssel auf dem Server, verschlüsselt auf der Platte),
  damit Erkennung, Eingang und Ablage aus UwUMail auch ohne Anmeldung laufen. Bestehende Dokumente
  werden beim nächsten Login einmal umgeschlüsselt. Eigener PR im UwUDocs-Repo.

## Funktionen

1. **Schnell erfassen:** ein Feld, sofort offen. Desktop: globales Tastenkürzel + Tray. iPhone:
   Widget, Teilen, Kurzbefehle/Action-Button. Android: Schnelleinstellungs-Kachel, Widget, Teilen.
   Webmail: Knopf in der Leiste. Text oder Sprache. Der Rohtext wird zuerst gespeichert, nichts geht
   verloren; die KI sortiert danach.
2. **KI sortiert:** aus einer Notiz werden Aufgabe (Heute/Bald/Geplant/Irgendwann, ggf. Person),
   Erinnerung (Zeit, Push), Termin, Notiz oder Journal. Jedes Ergebnis zeigt seine Quell-Notiz,
   Rückgängig macht es wieder zu einer Notiz im Eingang.
3. **Aufgaben:** Eingang, Heute, Bald (diese Woche), Geplant (Datum), Irgendwann. Listen/Projekte,
   Unterpunkte, Wiederholung. „Irgendwann“ bringt ab und zu ein, zwei Sachen wieder hoch.
4. **Planer:** Tagesansicht (Termine, fällige Aufgaben, Journal des Tages), Woche. Morgen-Check
   optional.
5. **Journal:** ein Eintrag je Tag, Text, Stimmung, Fotos, Impuls, privat-Schalter.
6. **Notizen:** frei, Tags, Anheften, Volltextsuche.
7. **Verknüpfen (optional):** Menschen (Kontakte/PRM), Mails („auf Mail X antworten“), Termine,
   UwUDocs. Die KI schlägt Verknüpfungen nur vor. Person/Mail zeigen verknüpfte Einträge.
8. **Rückblick:** auf Wunsch oder im Dezember, ein Jahr oder mehrere: erledigt, Themen, Menschen,
   Vergleich zu früher. Wird als Journal-Eintrag gespeichert.

## Umsetzung

- **Server:** Notizen und Journal in eigenen Tabellen, Inhalt verschlüsselt (Server-Schlüssel),
  Aufgaben als VTODO im Kalender-Speicher (eigene Liste „Space“). JMAP-Capability
  `urn:uwumail:jmap:space` (`SpaceNote/*`, `Journal/*`, `Space/capture`, Aufgaben über die
  bestehenden Kalender-Methoden bzw. `SpaceTask/*` als Sicht darauf). KI über `uwumail-assist`
  (Job je erfasster Notiz, Ergebnis mit Herkunft, Rückgängig). Erinnerungen über bestehende
  Push-Wege (Desktop, iOS-Relay, Web Push). MCP-Werkzeuge für Mello nur nach Freigabe.
- **Client/Webmail:** Bereich Space in der Leiste: Eingang, Heute, Bald, Geplant, Irgendwann,
  Planer, Journal, Notizen, Rückblick. Schnell-Erfassen überall.

## Phasen

1. Speicher + JMAP + Space-Bereich in Desktop und Webmail + Schnell-Erfassen (ohne KI).
2. KI-Sortieren, Erinnerungen/Push, CalDAV-Liste für Apple Erinnerungen.
3. Journal-Extras (Stimmung, Fotos, Impulse, Abend-Rückblick, Voreinstellungen), Verknüpfen.
   Server: Fotos nur als Upload (verschlüsselt); Immich-Auswahl offen, weil die PRM-Fotoquellen
   bewusst keine Bilder und Asset-IDs speichern – braucht eine eigene Entscheidung.
4. Mobil: iPhone-Widget/Teilen/Kurzbefehle, Android-Kachel/Widget, Sprache.
5. Rückblick. Parallel: UwUDocs-Schlüssel auf dem Server.
