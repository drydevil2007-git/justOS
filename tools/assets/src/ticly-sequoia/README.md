# Ticly Sequoia

Le icone di app, cartelle e file di justOS: il tema icone **Ticly Sequoia**,
lo stesso di ArcBase desktop (`arc-ui/icons/ticly-sequoia`), dallo stesso
autore di justOS.

Ogni file ha il nome che ha nel tema. Quelle che il tema ha in PNG sono le
sue immagini di 256 pixel; quelle che ha solo in SVG (`internet-group-chat`,
`arc-launchpad`, `system-run`, `preferences-desktop-user`,
`preferences-desktop-keyboard` e i tipi di file) sono disegnate a 256 pixel
con Chromium, su fondo trasparente.

`tools/assets/gen_pixicons.py` le mette nell'atlante delle icone
(`rootfs/system/gui/icons.qoi`) con i nomi di justOS; la tabella è `ICONS`
in quello script.

Molte icone di app non vengono dal tema ma sono di justOS, in plastica
satinata: una tessera di 824 su 1024 con gli angoli squircle (raggio 215,
la curva continua delle icone di Apple), una luce morbida in alto e i
simboli pieni con un leggero rilievo. Sono `justos-files.png` (File),
`justos-photos.png` (Foto), `justos-music.png` (Musica),
`justos-calculator.png` (Calcolatrice), `justos-text-editor.png` (Editor
di testo), `justos-notes.png` (Note), `justos-reminders.png` (Promemoria),
`justos-calendar.png` (Calendario), `justos-clock.png` (Orologio),
`justos-store.png` (Negozio), `justos-settings.png` (Impostazioni),
`justos-activity.png` (Gestione attività), `justos-info.png` (Info sistema),
`justos-terminal.png` (Terminale), `justos-trash.png` (Cestino),
`justos-magnifier.png` (Lente d'ingrandimento), `justos-snipping.png`
(Strumento di cattura), `justos-paint.png` (Paint), `justos-recorder.png`
(Registratore di suoni), `justos-emoji.png` (Emoji e simboli),
`justos-disks.png` (Gestione disco) e
`justos-launcher.png` (il tasto Just della dock: arancione, con il logo
nero e il punto bianco). Lo stesso vale per i giochi del Negozio:
`justos-game-gioco2048.png`, `justos-game-campominato.png`,
`justos-game-serpente.png`, `justos-game-sudoku.png` e `justos-game-tris.png`
(con i numeri in Allo). Restano di prima `justos-link.png` (Link) e
`just-chords.png` (Just Chords); i sorgenti SVG di quelle sono in
`tools/assets/src/icone-justos/app`.

`application-x-deb.png` (i pacchetti `.deb` nell'app File e nella finestra
«Installazione») è di justOS: la pagina di `application-x-executable.png`
senza l'ingranaggio, con una scatola di cartone e la fascia «DEB».
