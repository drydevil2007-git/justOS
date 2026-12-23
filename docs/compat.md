# Programmi Linux, Windows e Android su justOS

justOS esegue, oltre ai suoi programmi nativi, anche
programmi **Linux** e **Windows** per x86-64 e app **Android** e programmi
Java (vedi [più sotto](#programmi-java-e-app-android)), senza modificarli. Non c'è una
macchina virtuale: il programma gira nello stesso modo degli altri, in ring 3
e nel suo spazio di indirizzi; quando chiede qualcosa al sistema, justOS traduce
la richiesta nelle proprie chiamate.

L'idea è la stessa di [Wine](https://www.winehq.org/) e di
[WSL](https://learn.microsoft.com/windows/wsl/), in piccolo: nessun codice di
Microsoft o di Linux è copiato in justOS. Il supporto è scritto da zero a
partire dalle interfacce pubbliche (la ABI di System V per Linux, la
convenzione x64 e i pochi `.dll` di sistema per Windows).

## Programmi Linux

justOS carica un eseguibile ELF x86-64 e serve le chiamate di sistema Linux
che fa. Il programma può essere **collegato staticamente** (con
[musl](https://musl.libc.org/), `musl-gcc -static`, o costruito da Go e Rust)
oppure **dinamicamente con la glibc**, come quasi tutti i programmi delle
distribuzioni. Per questi il kernel carica il caricatore dinamico che il
programma chiede (`/lib64/ld-linux-x86-64.so.2`) e parte da lì; il
caricatore trova il programma nel vettore ausiliario e mappa le librerie
condivise con `mmap`.

Il caricatore, la glibc e le altre librerie vengono dai **pacchetti di
Debian**, non sono ricompilati: `tools/linux/debroot.py` scarica i pacchetti
indicati (controllando le somme SHA-256 dell'archivio), segue le loro
dipendenze e li scompatta in `build/winelinux` (con Wine) o in `build/linux`
(senza, `make WINE=0` e i test). L'immagine li porta nel volume di
sistema con la disposizione di Debian: tutto in `/usr`, con `/bin`, `/sbin`,
`/lib` e `/lib64` come collegamenti simbolici dentro `/usr` (JustFS ha i
collegamenti simbolici). L'app File non mostra queste cartelle. Quali
pacchetti, lo dice `LINUX_PKGS` nel `Makefile` (per ora `libc6`, la glibc
2.41 di Debian 13 con la sua localizzazione C.UTF-8 e quella italiana (vedi
*La lingua* sotto), `libwayland-client0` con `libxkbcommon0` per i programmi
con finestre, GTK 3, Firefox con il pacchetto della lingua italiana, e `dpkg`
con gli strumenti che usa, `tar`, `coreutils`, `diffutils`, `grep`, `sed`:
vedi "Pacchetti Debian"), più
`WINE_PKGS` (Wine) se non c'è `WINE=0`; `make linux-root` rifà l'albero. Il
CD live non le porta: il suo volume di
sistema viene letto in memoria all'avvio, e l'albero di Debian è più
grande di tutto il resto.

Un programma Linux si avvia come gli altri, per percorso o per nome:

```
sys:/home/hello            un eseguibile Linux qualunque
busybox ls -la             un programma installato (vedi "Installare programmi")
```

### Cosa vede il programma

| Area | Su justOS |
|---|---|
| `stdin`, `stdout`, `stderr` | la console; `stdin` legge una riga per volta, con l'eco dei tasti |
| file e cartelle | i volumi montati: il "/" di Linux è la radice del volume corrente, così `/home/x` è `<volume>:/home/x` |
| memoria | `brk` e `mmap` anonimo (il programma alloca e libera normalmente) |
| memoria condivisa | `memfd_create` (con i sigilli di `F_ADD_SEALS`), `shm_open` in `/dev/shm`, `MAP_SHARED` anonimo: chi la mappa vede le stesse pagine, anche tra processi diversi dopo `fork` o passandosi il descrittore su un socket; anche un `MAP_SHARED` di un file: le stesse pagine per tutti i processi, che `read` e `write` vedono e che tornano nel file (con `msync`, `fsync` e quando l'ultima mappatura se ne va) |
| lock dei file | `flock` (anche in attesa) e quelli di `fcntl` a intervalli di byte, del processo (con `F_GETLK` che dice di chi sono, e `EDEADLK` se due si aspettano a vicenda) o del file aperto (`F_OFD_SETLK`): due programmi con lo stesso database SQLite non si pestano i piedi |
| orologio | `clock_gettime`, `gettimeofday`, `nanosleep`; `timerfd` (una volta o periodico, anche a un'ora assoluta), che `poll` ed `epoll` aspettano |
| TLS | `arch_prctl(ARCH_SET_FS)` imposta la base del segmento FS del thread |
| casualità | `getrandom` |
| librerie condivise | il caricatore dinamico della glibc, `mmap` dei file (i byte di un file mappato più volte sono condivisi), `dlopen` |
| thread | `clone` per i thread, `futex` (anche i lock a eredità di priorità della glibc, `FUTEX_LOCK_PI`, `FUTEX_UNLOCK_PI`, `FUTEX_TRYLOCK_PI`, che i thread di Chromium e di Steam usano: senza prestito di priorità, perché tutti i thread ne hanno una sola, e un lock robusto il cui proprietario è finito torna con `EOWNERDEAD`), `set_tid_address` |
| contenitori | `unshare`, `chroot` e i mount di tipo bind (`mount` con `MS_BIND`, anche di un file solo, e `umount2`): una cartella con dentro `/dev`, `/proc` e `/home` del sistema, come la costruiscono bubblewrap e il lanciatore delle app Android; `proc`, `sysfs`, `devtmpfs` e `devpts` si montano come bind di sé stessi, un `tmpfs` lascia la cartella com'è. I mount valgono per il processo, chi condivide le sue cartelle e i figli che fa (`scripts/linux/bindmount-test.c`) |
| debug | `ptrace` quanto basta al server di Wine: `PTRACE_ATTACH` (al processo che l'ha chiesto con `prctl(PR_SET_PTRACER)`, o al proprio figlio, della stessa app), `wait4` che vede la fermata, `PEEKDATA` e `POKEDATA` sulla memoria dell'altro (anche sulle pagine in sola lettura, copiandole come Linux), `DETACH`; il processo non si ferma davvero |
| rete | socket TCP e UDP, `poll`, `select`, `epoll` (anche edge-triggered: un descrittore pronto torna solo quando gli succede qualcosa di nuovo, come su Linux, non a ogni attesa) |
| socket locali | `AF_UNIX` di tipo stream, datagram e seqpacket: `socketpair`, `bind`, `listen`, `connect`, `accept`, nomi su un percorso o astratti, descrittori passati con `SCM_RIGHTS`, `SO_PEERCRED`, le credenziali di chi ha scritto con `SO_PASSCRED` (`SCM_CREDENTIALS`, come il server di Wine impara il pid dei suoi processi), `shutdown` (anche `SHUT_RD`, che sveglia chi aspetta in lettura sullo stesso socket); il nome su un percorso non è un file del volume, ma `stat`, `access` e `unlink` lo vedono |
| collegamenti simbolici | `symlink`, `readlink`, `lstat`; i collegamenti fisici (`link`, `linkat`) sono copie del file, perché JustFS non li ha |
| finestre | Wayland: `WAYLAND_DISPLAY=wayland-0` in `XDG_RUNTIME_DIR=/home/tmp`, servito da `justwl` (vedi sotto) |
| utenti | tutto gira come `root` |
| nome del computer | `uname -n`, `gethostname`, `/etc/hostname`, `/proc/sys/kernel/hostname` e `/etc/hosts` danno il nome del dispositivo scelto al primo avvio o in Impostazioni (in minuscolo, "justos-pc" finché non ne scegli uno); un processo in un nuovo spazio UTS parte con lo stesso nome e `sethostname` lo cambia solo per quello spazio |
| processi nuovi | `fork` (il figlio vede la memoria del padre com'era; le pagine restano in comune finché uno dei due non ci scrive, e solo allora quella pagina si copia: un processo grande si sdoppia anche quando la memoria non basterebbe per due), `vfork` e `posix_spawn` (il figlio usa la memoria del padre finché non chiama `execve`), `execve` (anche degli script che iniziano con `#!`, di `/proc/self/exe` e da un programma con più thread: gli altri thread finiscono, come su Linux), `wait4`, `waitid`, `getppid`; i descrittori aperti passano al figlio, quelli con `O_CLOEXEC` si chiudono con `execve` |
| segnali | gestori con `sigaction` (`SA_SIGINFO`, `SA_RESTART`, `SA_ONSTACK`, `SA_RESETHAND`, `SA_NODEFER`) e `sigaltstack`, maschere per thread, `kill`, `tgkill`, `sigpending`, `sigtimedwait`, `sigsuspend`, `pause`, `SIGCHLD` quando un figlio finisce; `signalfd`, che legge i segnali bloccati (anche `SIGCHLD` con lo stato del figlio) come fanno l'init di Android e systemd; un'attesa interrotta da un gestore risponde `EINTR` o riparte da sola con `SA_RESTART`; un accesso non valido diventa `SIGSEGV` (e `SIGBUS`, `SIGILL`, `SIGFPE`) per chi ha un gestore; Ctrl+C manda `SIGINT` ai programmi che lo gestiscono; scrivere su una pipe o un socket che nessuno legge manda `SIGPIPE`; `SIGSTOP` (e `SIGTSTP`, `SIGTTIN`, `SIGTTOU` se non gestiti) ferma tutti i thread del processo fino a `SIGCONT` o `SIGKILL`, e il genitore lo vede con `SIGCHLD` (`CLD_STOPPED`, `CLD_CONTINUED`), `wait4` con `WUNTRACED`/`WCONTINUED` e `waitid` con `WSTOPPED`; nel Terminale Ctrl+Z sospende il programma Linux in primo piano (`SIGTSTP`), `jobs` elenca quelli sospesi, `fg` lo riprende e `bg` lo fa ripartire senza aspettarlo; i gruppi di processi del terminale ci sono: `setpgid`, `getpgid`, `setsid`, `getsid`, `tcsetpgrp`/`tcgetpgrp` (quello che serve a una shell con il controllo dei lavori per spostare il terminale tra i suoi lavori), `kill(-pgid)` e `kill(0)` arrivano a tutto il gruppo, Ctrl+C e Ctrl+Z al gruppo in primo piano, e chi legge il terminale da un gruppo dietro riceve `SIGTTIN` (o `EIO` se lo ignora) |

Le chiamate implementate bastano ai programmi da riga di comando: lettura e
scrittura di file, elenco di cartelle (`getdents64`), `stat`, `ioctl` per sapere
se l'uscita è un terminale, e così via. Una chiamata non ancora prevista compare
nel giornale di sistema come `unimplemented syscall N` (con `verbose on`), così
è facile vedere cosa manca.

Com'è fatto: `system/kernel/src/linux/` (il caricamento e le chiamate) e
`system/kernel/src/arch/syscall.rs` (l'istruzione `syscall` e le basi FS/GS di
ogni thread).

### La lingua

I programmi Linux parlano italiano, come il resto di justOS: GTK
(«Annulla», «Recenti», «Altre posizioni» nel selettore di file), Firefox,
i dialoghi di Wine, i messaggi della glibc e degli strumenti da riga di
comando («File o directory non esistente»). Servono tre cose:

- **le traduzioni**: `debroot.py` toglie dall'albero le traduzioni
  (`usr/share/locale`) tranne quelle italiane (`it/`, e `it_IT/` dove un
  pacchetto le ha), circa 1 MB in tutto; `libc-l10n` porta quelle dei
  messaggi della glibc, `libglib2.0-data` quelle di GLib («661 byte»);
- **la localizzazione `it_IT.UTF-8` della glibc**: la compila `debroot.py`
  (`--locales`, da `LINUX_LOCALES` nel `Makefile`) con il `localedef`
  dell'albero stesso, così il formato è quello della glibc 2.41 di Debian
  qualunque sia quella della macchina che costruisce, dalle definizioni del
  pacchetto `locales` (che resta fuori dall'albero: 13 MiB per tutte le
  lingue). Il risultato è la cartella `/usr/lib/locale/it_IT.utf8`, 2,9 MB,
  come la farebbe `locale-gen` senza archivio;
- **l'ambiente**: il kernel avvia i programmi con `LANG=it_IT.UTF-8` se
  quella cartella c'è (`linux::default_env`), altrimenti con `LANG=C.UTF-8`,
  che la glibc ha sempre: con una localizzazione che non trova, un programma
  resterebbe in "C", solo ASCII. Le due immagini di disco (con Wine e
  senza, quella dei test) hanno l'italiano; il CD live non ha l'albero di
  Debian.

Anche i numeri e le date sono italiani (`LC_NUMERIC` non resta "C"): un
programma GTK scrive «1,5 MB» e «50,0» come le app di justOS, non «1.5 MB».
Uno script che legge numeri o messaggi imposta da sé `LC_ALL=C`, come
fanno quelli di Debian e come fa la finestra «Installazione» quando lancia
`dpkg` (legge i suoi messaggi, «Setting up», in inglese); dal Terminale
`export LC_NUMERIC=C` (o `export LANG=C.UTF-8`) torna al punto e
all'inglese per i programmi avviati dopo. `make test-linux` controlla con
un piccolo programma (`scripts/linux/locale-test.c`) che `setlocale` trovi
la localizzazione e che numeri, date, i messaggi della glibc e quelli di
GTK arrivino in italiano.

### Programmi con finestre (Wayland)

I programmi Linux con un'interfaccia grafica (GTK, Qt, SDL, i browser)
parlano con un **compositor Wayland**. Su justOS il compositor è un
programma Linux, `justwl` (`system/linux/justwl/`, statico con la musl,
installato in `/usr/libexec/justos/justwl`), non una parte del kernel: un
suo errore chiude lui e non il sistema. Il kernel lo avvia quando parte la
scrivania e lo riavvia se si chiude (con una pausa che cresce se continua a
chiudersi subito). Ascolta su `/home/tmp/wayland-0`, lo stesso posto da ogni
volume, e serve ogni programma con un thread suo. Il programma usa la sua
`libwayland-client` di Debian, senza modifiche.

Tra `justwl` e la scrivania c'è un ponte del kernel
(`system/kernel/src/linux/wayland/`): il dispositivo `/dev/justos/wayland`,
che solo `justwl` può aprire. Con le sue ioctl apre, disegna e cambia le
finestre (consegna le righe cambiate di ogni fotogramma); leggendolo riceve
quello che succede alle finestre (puntatore, tasti, dimensione, focus,
chiusura). Il formato è in `system/libs/justdk/src/wlbridge.rs`. Se `justwl`
si chiude, le sue finestre spariscono e i programmi perdono la connessione;
quelli che ripartono trovano il compositor nuovo.

Ogni finestra del programma diventa una **finestra di justOS**, con la
cornice, i pulsanti, il vetro e le scorciatoie di tutte le altre (Just+Q la
chiude, F11 la mette a schermo intero): le decorazioni sono del server
(`xdg-decoration`, e il protocollo di KDE, che GTK guarda), così i programmi
non disegnano la loro barra del titolo. Il contenuto è quello che il
programma disegna.

| Protocollo | Cosa c'è |
|---|---|
| `wl_compositor`, `wl_subcompositor` | superfici, regioni, sottosuperfici (con il loro ordine), callback di frame legati al disegno della scrivania |
| `wl_shm` | buffer in memoria condivisa (`memfd`), ARGB8888 e XRGB8888; il compositor copia solo la parte cambiata e libera subito il buffer |
| `wl_output` | lo schermo, con la sua scala: su uno schermo ad alta densità il programma disegna al doppio dei pixel |
| `xdg_wm_base` | finestre (`xdg_toplevel`: titolo, dimensioni minime e massime, ridimensionamento dalla cornice, stato attivo, chiusura, la finestra a cui appartiene un dialogo) e popup (`xdg_popup`, posizionati con le regole del loro `xdg_positioner` dentro la finestra; un clic fuori chiude un menu) |
| `wp_viewporter` | una parte del buffer, mostrata a una dimensione data (Wine disegna in buffer più grandi delle sue finestre) |
| `wl_seat` | puntatore (movimento, pulsanti, rotellina) e tastiera, con una mappa XKB di justOS: i tasti arrivano già tradotti dal layout scelto, anche le lettere accentate |
| `wl_data_device_manager` | gli appunti, condivisi con quelli di justOS: il testo copiato in un programma Linux (o Windows, con Wine) si incolla in justOS e viceversa; niente trascinamento ancora |
| `zwp_pointer_constraints_v1`, `zwp_relative_pointer_manager_v1` | un gioco blocca il puntatore (la freccia sparisce e il programma riceve solo i movimenti relativi), un programma CAD lo tiene dentro la finestra; vale solo per la finestra attiva e finché la freccia è sul suo contenuto |

**Dialoghi.** Un programma dice a quale finestra appartiene un dialogo con
`xdg_toplevel.set_parent` (GTK lo fa per ogni finestra con
`gtk_window_set_transient_for`: il selettore di file, le domande, le
preferenze; Firefox per il selettore di Ctrl+O, non per "About Mozilla
Firefox", che resta una finestra come le altre). Il
compositor passa il legame alla scrivania (`App::ident` e `App::parent` in
`gui/wm.rs`), che tratta il dialogo come su macOS e Windows: si apre al
centro della sua finestra (dentro lo spazio delle finestre, non nella
posizione a cascata), resta sempre sopra di lei e sul suo desktop; quando la
finestra viene portata davanti (un clic, il dock, Alt+Tab, la vista
d'insieme) i dialoghi salgono subito sopra e quello più in alto ha il fuoco,
così un clic sulla finestra lascia la tastiera al dialogo e il programma non
sembra fermo dietro una domanda nascosta. Ridurre la finestra riduce anche i
suoi dialoghi, riaprirla li riporta; un dialogo che si apre mentre la
finestra è ridotta aspetta ridotto con lei. I dialoghi non hanno un riquadro
loro nella vista d'insieme (stanno sopra quello della finestra, nello stesso
punto) né una voce nel menu del dock. Il legame può arrivare prima o dopo il primo
disegno e cambiare o sparire (`set_parent` con null); se la finestra a cui
apparteneva un dialogo si chiude, il dialogo passa a quella a cui apparteneva
lei, o a nessuna, come dice xdg-shell, e resta aperto finché il programma
non lo chiude. Una domanda aperta senza dire di chi è resta una finestra
come le altre.

`make test-wayland` lo prova con un piccolo client (`scripts/linux/wl-test.c`)
compilato al volo contro la `libwayland-client` e la `libxkbcommon` di Debian.

### GTK 3

L'immagine porta **GTK 3** di Debian (`libgtk-3-0t64`, con il caricatore SVG
delle icone e i programmi di prova `gtk3-widget-factory` e `gtk3-demo` in
`sys:/usr/bin`). I programmi GTK hanno l'aspetto di justOS: il tema
**justOS** (`rootfs/usr/share/themes/justOS/gtk-3.0/gtk.css`, scelto da
`rootfs/etc/gtk-3.0/settings.ini`) dà alla finestra il colore del corpo
delle finestre di justOS, e usa testo bianco, pulsanti a pillola e il
bianco di just UI per spunte, interruttori, barre e il pulsante principale
(con il nero sopra), e il carattere Allo. Parte da Adwaita scuro
(che GTK ha dentro di sé) e copre anche lo stato delle finestre che non sono
davanti: una finestra GTK resta uguale davanti e dietro, come quelle di
justOS.

I programmi GTK partono con `GTK_THEME=justOS` (il kernel imposta la
variabile in `linux::default_env`): just UI ha un solo aspetto, scuro, e il
tema chiaro `justOS-light` delle versioni precedenti non c'è più.
Lo sfondo della finestra GTK è pieno (lo stesso colore del corpo delle
finestre di justOS): Firefox legge da lì i colori dei suoi dialoghi e lo
"trasparente" lo prendeva per bianco, anche con il tema scuro.

**Il selettore di file.** Il selettore di GTK (Apri e Salva di Firefox, il
pulsante file di `gtk3-widget-factory`) si apriva su "Recent", vuoto, e
"Trash" nella barra laterale rispondeva solo "Operation not supported":
`trash:///` lo serve GVfs, il servizio di GNOME per il cestino e i dischi
in rete, che passa da D-Bus. Ora:

- si apre nella cartella del programma, cioè nella home per uno avviato
  dalla scrivania (dal Terminale, nella cartella corrente). È
  l'impostazione `startup-mode='cwd'` di `org.gtk.Settings.FileChooser`:
  i programmi Linux partono con `GSETTINGS_BACKEND=keyfile` (in
  `linux::default_env`), e il backend a file di GLib legge i valori
  predefiniti di justOS da `/etc/glib-2.0/settings/defaults`
  (`rootfs/etc/glib-2.0/settings/defaults`). Le impostazioni che il
  programma cambia (dimensioni del selettore, ordinamento, file nascosti)
  restano in `~/.config/glib-2.0/settings/keyfile`; prima stavano in
  memoria e si perdevano a ogni chiusura. Firefox sceglie da sé la
  cartella quando ne ha una: Salva parte da `Scaricati` (o dall'ultima
  usata per salvare), Apri dall'ultima da cui ha aperto un file;
- "Recent" funziona: GTK ricorda i file scelti nel selettore in
  `~/.local/share/recently-used.xbel` e li mostra lì, in tutti i programmi
  GTK (provato con `gtk3-widget-factory` e con Ctrl+O in Firefox);
- "Trash" non c'è più. Nessuna impostazione lo toglie (la barra laterale lo
  mostra nei programmi che accettano anche posti non locali, come
  `gtk3-widget-factory`; non in Firefox), quindi lo fa un piccolo modulo GTK
  di justOS, `tools/linux/justos-gtk.c`: spegne la proprietà `show-trash`
  di ogni barra laterale quando compare. L'immagine lo compila contro il
  GTK dell'albero (il passo `root` del `Makefile`, in
  `/usr/lib/x86_64-linux-gnu/gtk-3.0/modules`) e GTK lo carica da
  `gtk-modules` in `rootfs/etc/gtk-3.0/settings.ini`. Il Cestino di justOS
  è nell'app File.

**Aprire un file da un programma Linux.** "Apri" nel pannello dei download di
Firefox (GLib, `g_app_info_launch_default_for_uri`) e `xdg-open` finiscono
sullo stesso percorso del doppio clic nell'app File. Non c'è D-Bus, quindi il
ponte è un file speciale: un programma scrive `open <percorso>` (o
`show <percorso>`, per mostrare la cartella) in `/dev/justos/open`
(`linux/opener.rs`); la scrivania legge la coda e chiama `open_file`, cioè
`apps::for_file`: un `.exe`/`.msi` passa da Wine (la prima volta con la
finestra di preparazione di justOS), i documenti e le immagini si aprono
nelle app di justOS, una cartella nell'app File. Il percorso può essere
Linux, un indirizzo `file://` o `http(s)://`. L'helper è lo script
`/usr/bin/justos-open` (e `/usr/bin/xdg-open`, identico, con `--show` per la
cartella), registrato da `justos-open.desktop` come applicazione predefinita
(`/etc/xdg/mimeapps.list`, `/usr/share/applications/mimeinfo.cache`) per i
tipi di file più comuni, `application/octet-stream` e `inode/directory`.
In Firefox il clic su un file scaricato lo apre senza chiedere con quale
app: `rootfs/etc/firefox-esr/justos.js` imposta
`browser.download.always_ask_before_handling_new_types=false`, e la
cartella dei download è `sys:/home/Scaricati`, quella che l'app File mostra
(anche `rootfs/home/.config/user-dirs.dirs` e `distribution/policies.json`).
Un documento o un'immagine si aprono subito. Per un programma o un
installatore Firefox chiede invece una volta "Open Executable File?": è una
domanda di sicurezza e resta; dopo la conferma il file va a justOS come
sopra (un `.exe` la prima volta passa dalla finestra di preparazione di
Wine). Firefox apre la domanda come finestra modale della sua finestra
attiva (`Services.ww.activeWindow` in `Prompter.sys.mjs`), quindi come
dialogo di quella finestra: la scrivania la tiene sopra Firefox (vedi
*Dialoghi* sopra) e un clic su Firefox non la nasconde (verificato con un
`.exe` scaricato: dopo un clic sulla pagina o sul titolo di Firefox, anche
dopo un clic sulla scrivania, la domanda resta sopra; il selettore di
Ctrl+O resta sopra anche quando si riporta Firefox davanti dal dock). Firefox
riconosce un programma da `access(X_OK)`, che in justOS risponde sì per una
cartella, per un file con il permesso di esecuzione e per quelli che justOS
apre come programmi anche senza: `.exe`, `.msi`, `.bat`, `.cmd`, `.com`,
`.lnk`, `.apk`, `.jar`, `.dex`, AppImage, `.desktop`, e ogni ELF o MZ dai
primi byte (`runnable` in `linux/fd.rs`). Prima `access` diceva sì per
tutto, e Firefox avrebbe chiesto anche per un `.txt`. Il tipo di file è
registrato per `.exe`, `.msi`, `.bat`, `.deb`, AppImage, `.desktop`, script
ed ELF (e `application/octet-stream` per gli altri).

**Errori dei programmi Windows.** Quando un programma Windows si chiude per
un errore (eccezione non gestita, stato 0xC0000005 e simili) Wine non apre più
la console "Wine Debugger" né la finestra "Program Error": `winedbg` è
spento tra le DLL del prefisso (`tools/linux/winelook.py` aggiunge a
`wine.inf` l'override `winedbg.exe=""`, che vale anche per i programmi
avviati dal terminale e arriva ai prefissi già fatti quando wineboot
rilegge `wine.inf`) e, per i prefissi non ancora aggiornati, da
`WINEDLLOVERRIDES=winedbg.exe=d` nei programmi avviati dalla scrivania.
Togliere i valori `AeDebug` non basta: senza di loro Wine avvia
`winedbg --auto` lo stesso. Al posto del debugger, per un programma avviato
dalla scrivania (doppio clic, Firefox, `xdg-open`), la scrivania mostra la
notifica «nome.exe» si è chiuso per un errore (`check_wine` in
`gui/desktop.rs`, dallo stato di uscita di Wine: un NTSTATUS di errore,
0xC......., tranne 0xC000013A, la chiusura con Ctrl+C). Un programma chiuso
normalmente non ne lascia; uno avviato dal terminale scrive l'errore lì.

Non ci sono ancora D-Bus (e quindi GVfs) e l'accessibilità; le
impostazioni (GSettings) stanno in un file (vedi *Il selettore di file*
sopra). L'avvio di un programma GTK prende qualche secondo.

`make test-gtk` avvia `gtk3-widget-factory` dalla console seriale e
controlla la sua finestra sullo schermo: c'è, ha i colori del tema e non il
blu di Adwaita.

### Firefox

**Firefox ESR** di Debian è nel sistema (`firefox-esr` in `LINUX_PKGS`;
per questo anche l'immagine senza Wine è di 1 GiB) e gira con i suoi processi figli e le
pagine web dalla rete. Sotto emulazione, senza accelerazione, la prima
finestra arriva dopo una quarantina di secondi.

Per ogni processo figlio (schede, rete, estensioni) Firefox fa `clone` in
nuovi spazi dei nomi, e il figlio, prima di `execve`, ne crea un altro con
`clone(CLONE_FS)`: un piccolo aiutante che fa `chroot` per la sandbox.
Quando `fork` copiava subito tutta la memoria, ogni figlio nuovo costava per
un momento due copie del processo principale (centinaia di MiB): la memoria
finiva, `clone` rispondeva `ENOMEM` e Firefox si fermava apposta
(`MOZ_CRASH(failed to clone chroot helper process)`, nel giornale
`page fault at ... (libxul.so+0x2fb2934) (address 0x0)`), oppure le schede
nuove non partivano (`fork() failed: Cannot allocate memory`). Ora le pagine
restano in comune e il figlio costa solo quelle che cambia prima di
`execve`. Con 512 MiB Firefox parte, ma la memoria finisce comunque appena
apre le schede: serve almeno 1 GiB (quello di `make run`).

Firefox è in italiano: `firefox-esr-l10n-it` porta il pacchetto della
lingua (`/usr/lib/firefox-esr/browser/extensions`, 380 KB) e Debian imposta
`intl.locale.requested` vuoto (`/etc/firefox-esr/firefox-esr.js`), cioè
«segui la lingua del sistema»: con `LANG=it_IT.UTF-8` (vedi *La lingua*)
menu, pagina di benvenuto e nuova scheda sono in italiano, e i
siti ricevono l'italiano come lingua preferita. Il controllo ortografico
usa il dizionario di `hunspell-it` (`/usr/share/hunspell`, dove lo cerca il
Firefox di Debian); `dictionaries-common`, che lo registrerebbe per altri
programmi con script Perl, resta fuori (`LINUX_SKIP`).

Ai siti Firefox si presenta come Firefox su Windows 10 a 64 bit
(`general.useragent.override`, `general.platform.override` e
`general.oscpu.override` in `/etc/firefox-esr/justos.js`): le pagine di
download propongono così la versione per Windows di programmi, driver e
giochi, che qui gira con Wine, invece di quella per Linux, che di rado si
installa. Il numero di versione nella stringa segue quello di Firefox (140)
e va cambiato con lui.

Alla chiusura Firefox ferma il thread che raccoglie i rapporti della sandbox
(`SandboxReporter`): fa `shutdown(SHUT_RD)` sul socket `AF_UNIX` seqpacket
su cui quel thread aspetta in `recvmsg`, e poi lo aspetta con
`pthread_join`. justOS segnava il lato chiuso solo per l'altra parte (che
riceveva `EPIPE`) e non svegliava chi leggeva: `recvmsg` restava ferma, il
thread principale aspettava per sempre e dopo 63 secondi il controllo di
Firefox lo fermava apposta (`RunWatchdog`, nel giornale
`page fault at ... (libxul.so+0x6ee9c71) (address 0x0)`). Ora, come in
Linux, quando una delle due parti chiude un verso della connessione, chi
legge riceve quello che resta e poi la fine (0) invece di aspettare, e chi
scrive riceve `EPIPE`. Firefox con 1 GiB, sotto emulazione, ora esce da solo
in 6-20 secondi.

I programmi Linux con una finestra compaiono tra le applicazioni (e nella
ricerca) da soli: il launcher legge i file `.desktop` di
`sys:/usr/share/applications` (nome, anche in italiano, programma, icona;
quelli con `NoDisplay` o `Terminal` restano fuori) e prende l'icona PNG dal
tema `hicolor`. La stessa icona va nel dock mentre il programma è aperto.

Le pagine web (`.html`) e i link si aprono in Firefox quando c'è. Se Firefox
è già aperto, una seconda pagina non gli si può ancora passare (manca D-Bus):
una notifica lo dice. Firefox vede solo i file del volume di sistema.

### Audio

I programmi Linux suonano attraverso **PulseAudio**: il kernel ha un
piccolo server del suo protocollo nativo (`linux/pulse`), su un socket Unix
come quello di Wayland (`/home/tmp/pulse/native`, che `PULSE_SERVER`
indica a ogni programma). La `libpulse` di Debian (`libpulse0`, con
`paplay` e `pactl` di `pulseaudio-utils`) parla con lui senza saperlo:
Firefox (attraverso cubeb), Wine (`winepulse.drv`) e ogni programma che
usa PulseAudio direttamente. PulseAudio e non ALSA perché è la prima strada
che Firefox e Wine provano, e perché un protocollo su un socket si fa come
il server Wayland, mentre ALSA vorrebbe i dispositivi `/dev/snd` con i loro
`ioctl` e la memoria condivisa.

Il server ha una sola uscita, `justos`, e accetta flussi di riproduzione
in quasi ogni formato (interi a 8, 16, 24 e 32 bit, float, A-law, µ-law,
fino a 32 canali e 384 kHz): li converte in stereo a 16 bit e li passa al
mixer del kernel (`dev/audio`), che li mescola ai suoni di sistema alla
frequenza della scheda e applica il volume di sistema. Il volume di un
flusso vale solo per lui; quello dell'uscita è il volume di sistema
(`pactl set-sink-volume` lo cambia come le Impostazioni). Il server conta i
byte come `memblockq` di PulseAudio (richieste, prebuffer, drain,
underflow), così i programmi riempiono il buffer quanto si aspettano.

Per la sincronia di audio e video conta l'orologio: `GET_PLAYBACK_LATENCY`
risponde con i campioni che il mixer ha davvero preso dal flusso e la
latenza dell'uscita (quello che la scheda ha ancora in coda, che i driver
dicono con `audio_queued`). In Firefox l'orologio di una pagina resta
entro pochi millisecondi da quello di sistema. Senza scheda audio i flussi
vengono consumati in tempo reale lo stesso, a 48 kHz, e i programmi non si
bloccano.

Il server **registra** anche, da due sorgenti: `justos-mic`, il
microfono (la predefinita), e `justos.monitor`, quello che l'uscita suona.
Un flusso di registrazione (`CREATE_RECORD_STREAM`: `parec`, `getUserMedia`
di Firefox, la cattura WASAPI di Wine) diventa una registrazione del kernel
(`dev/capture`), che riceve il suono convertito alla frequenza del flusso;
il server lo manda al programma nel formato che ha chiesto, a frammenti
della dimensione che ha chiesto (`fragsize`, con `adjust_latency` come
PulseAudio). Il microfono è il primo ingresso di una scheda (il driver
`hda` registra da microfono o ingresso di linea); senza ingresso il
microfono dà silenzio al ritmo dell'orologio, a 48 kHz, così i programmi
non restano ad aspettare. Il monitor riceve il mix del mixer, con i suoni
di sistema, e tiene il mixer in moto anche quando nessuno suona. Ci sono
le informazioni sulle sorgenti e sui flussi (`pactl list sources`,
`pactl list source-outputs`), la latenza (`GET_RECORD_LATENCY`), il volume
e il muto del microfono e di ogni flusso, cork, flush e lo spostamento di
un flusso da una sorgente all'altra.

Il microfono chiede il **permesso del microfono** di justOS, come le app:
la prima volta compare «*parec* vuole usare il microfono — Consenti / Non
consentire», la risposta resta e *Impostazioni → Privacy delle app* la
mostra. I programmi Linux non hanno una sandbox (leggono i file
dell'utente come su Linux), ma il microfono passa solo da questo server,
quindi il permesso si può chiedere lì: il programma è riconosciuto dal
kernel per il suo eseguibile, con l'id `linux.<programma>`
(`linux.firefox-esr`, `linux.parec`; dalla shell
`perms allow linux.parec microphone`), e il nome che il client dice di sé
serve solo per il testo della finestra. Senza schermo, la richiesta è
negata. Il monitor non chiede permessi: è il suono che l'utente sente già.

Mancano la memoria condivisa per i campioni (passano sul socket), i
campioni salvati nel server e gli eventi di `SUBSCRIBE` (accettato, ma non
manda nulla: Firefox e Wine non ne hanno bisogno).

## Programmi Windows

I programmi Windows li esegue `winrun`, un programma di justOS
(`system/apps/winrun`). `winrun` carica l'eseguibile `.exe` (PE32+ per x64),
mette i propri indirizzi nella tabella delle importazioni al posto delle
funzioni di `kernel32.dll` e `msvcrt.dll`, prepara un blocco di thread (TEB) e
salta al punto d'ingresso. Il programma gira nello stesso processo di `winrun`:
quando chiama, per esempio, `printf`, chiama il codice di `winrun`, che a sua
volta usa le chiamate di justOS.

Un `.exe` si avvia per nome (justOS riconosce l'intestazione `MZ` e usa `winrun`
da solo) o esplicitamente:

```
hello.exe                  justOS vede che è un programma Windows e lo avvia
winrun hello.exe alpha     lo stesso, scritto per esteso
```

Sono gestiti i **programmi x64** costruiti con
[MinGW-w64](https://www.mingw-w64.org/) (`x86_64-w64-mingw32-gcc`), da console
e con finestre:

| Area | Su justOS |
|---|---|
| console | i tre flussi standard, `printf`/`scanf` e famiglia, `fgets(stdin)`, `getchar`, `ReadConsole` |
| file | `fopen`/`fread`/`fgets`/`fscanf`/`fseek` e `CreateFile`/`ReadFile`/`WriteFile`; i percorsi Windows (`C:\x`) diventano percorsi di justOS |
| runtime C | memoria (`malloc`, `HeapAlloc`, `VirtualAlloc`), stringhe, `ctype`, `strtol`/`strtod`, `qsort`/`bsearch`, `rand`, `time`/`localtime`, matematica |
| finestre (`user32`) | classi di finestra, `CreateWindowEx`, il ciclo dei messaggi (`GetMessage`, `PeekMessage`, `DispatchMessage`), timer, messaggi di mouse e tastiera, `WM_PAINT`, `MessageBox` |
| disegno (`gdi32`) | penne, pennelli e caratteri, rettangoli, ellissi, linee, poligoni, testo e `DrawText`, DC in memoria con `BitBlt` |

Un `.exe` con finestre (sottosistema GUI) si apre con un doppio clic senza
Terminale: le sue finestre sono finestre di justOS. Nell'immagine di disco,
che ha Wine, il doppio clic passa invece da Wine (vedi "Aprire con un doppio
clic"); `winrun` resta dove Wine non c'è (il CD live, `make WINE=0`) e dalla
shell. Una funzione importata che
`winrun` non conosce non ferma più il programma: lo stub lo dice una volta e
restituisce 0.

Mancano il registro, i processi e i thread veri, i controlli comuni
(`comctl32`), DirectX e i programmi a 32 bit.

Com'è fatto: `system/apps/winrun/src/pe.rs` (il caricatore),
`system/apps/winrun/src/win.rs` (`kernel32`), `crt.rs` (il runtime C) e
`gui.rs` (`user32` e `gdi32`).

### Wine

`winrun` basta ai programmi piccoli. I programmi Windows veri (controlli
comuni, registro, processi, installatori) li esegue **Wine 10** di Debian,
senza modifiche, sopra lo strato Linux. Wine è **nell'immagine di disco di
serie** (`make`, e `justos-img.zip` delle release), a 64 bit e con le DLL per
i programmi a 32 bit: un doppio clic su un `.exe` nell'app File lo avvia
senza installare nulla. Per questo l'immagine è da 5 GiB (vedi sotto).
`make WINE=0` costruisce l'immagine di prima, senza Wine, da 1 GiB; i test
usano quella (`build/justos-test.img`). Il **CD live non ha Wine**: il suo
volume di sistema sta in memoria e non porta le librerie di Debian, quindi i
programmi Windows (con Wine) girano solo dall'immagine di disco, installata
su una chiavetta o in una macchina virtuale.

Dalla shell:

```
cd sys:/usr/lib/wine
./wine64 notepad              il Blocco note di Wine
./wine64 winecfg              la configurazione di Wine
./wine64 cmd /c echo ciao     un programma da console
./wine64 "C:\Program Files\Windows NT\Accessories\wordpad.exe"
```

Wine segue `LANG` (vedi *La lingua*): il Blocco note si apre come
«(senza nome) - Blocco Note», con i menu (File, Modifica, Trova,
Visualizza, Aiuto) e la finestra «Apri» in italiano. Le traduzioni sono
dentro le DLL di Wine; serve solo la localizzazione della glibc.

La prima volta Wine prepara il disco `C:` (il suo prefisso, in
`/home/.wine`): ci vuole circa un minuto, di più nell'emulatore (in QEMU
circa 110 secondi). Con un doppio clic su un `.exe` o `.msi` nell'app File
(vedi "Aprire con un doppio clic") si apre una finestra di justOS,
«Programmi Windows», con una barra di avanzamento, la percentuale e i minuti
rimasti; la finestra grigia di Wine non compare più. Finita la
preparazione il programma parte da solo. Dettagli
(`system/kernel/src/gui/apps/winprep.rs`):

- `wineboot --init` gira con `WAYLAND_DISPLAY` e `XDG_RUNTIME_DIR` vuoti
  (servono tutti e due, altrimenti libwayland ripiega su `wayland-0` e la
  finestra di Wine compare) e `WINEDEBUG=-all`. Wine Mono e Wine Gecko sono
  nell'immagine (vedi sotto), quindi Wine non chiede di scaricarli;
  `WINEDLLOVERRIDES=mscoree,mshtml=` li spegne solo se mancano (un'immagine
  costruita senza).
- L'avanzamento sono i byte scritti sul volume di sistema rispetto al totale
  atteso; il totale si impara alla prima volta
  (`sys:/home/.cache/justos-winprep`), prima è stimato dalle DLL.
- Gli altri programmi aperti durante l'attesa vanno in coda e partono alla
  fine. «Annulla» (o chiudere la finestra) ferma Wine e toglie il prefisso a
  metà; un nuovo doppio clic ricomincia. Se la preparazione fallisce la
  finestra offre «Riprova» e «Chiudi». Anche dopo un aggiornamento di Wine
  (cambia `wine.inf`) la finestra compare, con un testo più breve.
- Il dock non mostra la percentuale (servirebbe una variante in `bar.rs`).

**Installare con un `.msi`.** Il doppio clic su un `.msi` (sul disco di
sistema: Wine vede solo `sys:`) lancia `msiexec /i` in un thread e mostra
«Installo ...». Finita l'installazione, i collegamenti che Wine scrive in
`~/.local/share/applications/wine` e sul desktop di Windows entrano nel
launcher con il loro nome e la loro icona
(`system/kernel/src/gui/apps/winapps.rs`), e una notifica dice
««Nome» è installato». Un programma installato si avvia dal launcher e può
essere fissato nel dock. I `.msp` e i `.msix`/`.appx` non sono supportati e
lo dicono. Provati in QEMU: l'MSI di 7-Zip a 64 bit e quello di PuTTY
(`msiexec /i ... /qn`), l'installatore a 32 bit di 7-Zip e quello di
Notepad++ (programmi con un installatore proprio, NSIS, con `/S`: girano
nel modo WoW64), e il collegamento `.lnk` che Notepad++ mette nel menu
Start, che diventa `Notepad++.desktop` (quindi una voce del launcher) e che
`start` apre. I nomi di file non ASCII passano dall'API larga di Windows
(`CreateFileW`/`FindFirstFileW` con «caffè àèìòù 日本.txt») e tornano
uguali. Non provati: un MSI a 32 bit vero e proprio.

**Quanto spazio.** Debian costruisce le DLL di Wine con le informazioni di
debug dentro: 1302 MiB, di cui 1019 servono solo a un debugger. Quando si
costruisce l'immagine `tools/linux/pestrip.py` toglie quelle sezioni, che
sono sempre le ultime del file, e lascia uguale tutto il resto, compreso il
segno «Wine builtin DLL» con cui Wine riconosce le proprie (`strip` e
`objcopy` lo riscriverebbero). Le DLL restano 283 MiB. Accanto ci sono
431 MiB di Wine Mono e Wine Gecko, circa 220 MiB di Mesa (soprattutto LLVM,
per llvmpipe e lavapipe) e 7 MiB di caratteri Liberation, Carlito e
Caladea. Il disco `C:` che Wine prepara al primo avvio copia le DLL in
`system32` e `syswow64` (Mono e Gecko no: Wine li usa dalla loro
cartella): 335 MiB scritti invece di 1,4 GiB, e la preparazione dura meno.
L'immagine resta da 5 GiB: dopo restano circa 3 GiB per i file dell'utente
e i programmi dello store. `make SIZE=8G` la fa più grande.

Le finestre passano per il driver Wayland di Wine e diventano **finestre di
justOS**. Wine disegna da sé la cornice di Windows, perché Wayland non gliene
offre una del server: il compositor la riconosce dai colori della barra del
titolo e la lascia fuori, così resta solo la cornice di justOS. Una cornice
da finestra di dialogo, più sottile, dice che la finestra non si
ridimensiona. `tools/linux/winelook.py` aggiunge al `wine.inf` di Wine, che
ogni prefisso installa, l'aspetto di justOS (just UI): colori scuri con la
selezione grigio chiaro, Allo per l'interfaccia (menu, finestre
di dialogo, messaggi) e DejaVu Sans Mono per i caratteri a larghezza fissa e
il Blocco note.

Provati: Blocco note, WordPad, Editor del Registro, winecfg, Task Manager,
WineMine, `cmd`; e programmi veri scaricati: 7-Zip 26.06 (l'MSI a 64 bit,
l'installatore a 32 bit, `7z.exe` che comprime ed elenca un archivio, il
File Manager), PuTTY 0.85 (l'`.exe` da solo e l'MSI a 64 bit) e
Notepad++ 8.9.9.1 (installatore e programma). Non si garantisce che un dato
programma funzioni: i programmi grandi possono usare parti di Windows che
Wine non ha, o chiamate di Linux che il kernel non fa ancora. Il suono passa da `winepulse.drv` e dal server PulseAudio
del kernel (vedi sopra), in uscita (WASAPI, `waveOut`) e in entrata (la
cattura di WASAPI, dal microfono, con il suo permesso): lo prova
`make test-wine-audio`. Gli appunti sono condivisi con justOS: il driver
Wayland di Wine 10.0 non li aveva, li aggiunge
`tools/linux/wine/winewayland-clipboard.patch` (testo). Mancano ancora le
icone nell'area di notifica.

**Grafica 3D, con il processore.** Con Wine l'immagine porta Mesa di
Debian (`libegl-mesa0`, `libgl1-mesa-dri`, `mesa-vulkan-drivers` in
`WINE_PKGS`): *llvmpipe* disegna OpenGL e *lavapipe* Vulkan, tutti e due con
il processore, senza scheda grafica. Il driver Wayland di Wine apre OpenGL
con EGL sulla sua finestra Wayland, e Mesa consegna i fotogrammi come buffer
`wl_shm` normali, che il compositor mostra come le altre finestre (niente
dmabuf). Sopra ci sono le strade di Wine: **OpenGL** (WGL) direttamente,
**Direct3D 9, 10 e 11** con wined3d (che traduce in OpenGL; si presenta ai
programmi come una «NVIDIA GeForce GTX 470», la scheda finta che wined3d
sceglie per llvmpipe), **Direct3D 12** con vkd3d (che traduce in Vulkan) e
**Vulkan** con `winevulkan`. `debroot.py` tiene solo lavapipe tra i driver
Vulkan di Mesa (gli altri sono per schede che il kernel non pilota) e
lascia fuori i livelli di Vulkan. La stessa Mesa dà a Firefox **WebGL**
(una pagina che colora un `<canvas>` WebGL e rilegge il pixel lo vede
giusto, con il renderer «llvmpipe»).

Al kernel sono servite due cose. `mincore` dice davvero quali pagine sono
mappate: Mesa la usa per distinguere una `wl_egl_window` da un puntatore di
una versione vecchia, e quando `mincore` diceva «tutte» Mesa leggeva il
numero di versione come un indirizzo e si fermava (ogni contesto OpenGL
falliva, e con lui wined3d). E i processori: `sched_getaffinity`,
`/proc/cpuinfo` e `/sys/devices/system/cpu` (`online`, `cpuN/topology/...`)
li elencano tutti, perché Wine ne ricava `GetLogicalProcessorInformation` e
llvmpipe disegna con tanti thread quanti processori vede.

**Grafica 3D sulla GPU, con virtio-gpu (venus).** In una macchina virtuale
con una virtio-gpu che offre il 3D (QEMU con `virtio-gpu-gl-pci,venus=on,blob=on`
e virglrenderer con venus) justOS disegna con la scheda dell'host. Il driver
`virtiogpu` registra la GPU 3D nel kernel (`dev/gpu.rs`) e il livello Linux
le dà un *render node* DRM (`/dev/dri/renderD128`, `linux/drm.rs`) con gli
ioctl di virtio-gpu che Mesa usa (contesti con capset, risorse blob mappate,
EXECBUFFER con le sync file), più il sysfs con cui libdrm lo trova.
- **Vulkan**: *venus* di Mesa passa i comandi Vulkan all'host. Quello di
  Debian (Mesa 25.0) non ha `VK_KHR_load_store_op_none`, che DXVK chiede:
  `tools/linux/mesavenus.sh` costruisce `libvulkan_virtio.so` da Mesa 26 e
  lo mette al suo posto. Il compositor non prende dma-buf, quindi Vulkan
  presenta in `wl_shm` (`MESA_VK_WSI_DEBUG=sw`, di serie con una GPU 3D).
- **OpenGL**: *zink* (OpenGL su Vulkan) su venus. justwl offre
  `zwp_linux_dmabuf_v1` 4 con il render node nel feedback, così EGL trova la
  GPU; con `MESA_LOADER_DRIVER_OVERRIDE=zink` (di serie con una GPU 3D) zink
  presenta con il WSI di Vulkan, in `wl_shm`. Dove zink non può (un host
  senza GPU) Mesa torna a llvmpipe da sola.
- **Programmi Windows**: Direct3D 9, 10 e 11 con DXVK (Vulkan) o con wined3d
  (OpenGL, quindi zink), Direct3D 12 con vkd3d, Vulkan con winevulkan: il
  driver Wayland di Wine è costruito con Vulkan (`tools/linux/winentdll.sh`).

I test GUI con `# gpu: venus` nel file dei passi usano un QEMU costruito da
`scripts/build-qemu-venus.sh` (QEMU 10.1, virglrenderer 1.3, una patch per
`-display egl-headless` senza render node). Sul runner, che non ha GPU,
l'host disegna con lavapipe, che venus dichiara come processore: zink allora
vuole `D3D_ALWAYS_SOFTWARE=1`. Risultati (`scripts/gui/gpu.steps`,
`vulkan3.steps`, `gl2.steps`): vkcube gira; DXVK crea il dispositivo su
«Virtio-GPU Venus» e il triangolo di d3dtest esce giusto con Direct3D 9, 11
e 12; eglinfo dice «zink Vulkan 1.4 (Virtio-GPU Venus)» con OpenGL 4.6;
es2gears fa 60 fotogrammi al secondo con la sincronia e circa 600 senza.

**Grafica Intel integrata (i915).** `linux/i915.rs` mostra una GPU Intel ai
programmi come `/dev/dri/renderD129`, con gli ioctl del driver i915 di Linux
che usano iris (OpenGL) e anv (Vulkan) di Mesa: oggetti GEM nella memoria
del computer, VM con indirizzi scelti dal programma (softpin), EXECBUFFER2,
sync object binari e a linea temporale, sync file, query della topologia.
Il lavoro lo fa il driver `intelgpu` (vedi `docs/driver.md`). Per le prove
senza scheda, `gpu intel-prova` nella shell registra una Tiger Lake finta (con
`1616` una Broadwell, con `5a84` una Apollo Lake) che
dà ogni batch per finito senza eseguirlo:
`scripts/gui/intel1.steps` la prova con vulkaninfo ed eglinfo.

**Grafica AMD (amdgpu).** `linux/amdgpu.rs` fa lo stesso per le AMD RX Vega, RX 5000, 6000 e 7000 e i Ryzen con grafica da 2000 a 9000 e AI 9,
come `/dev/dri/renderD130`, con gli ioctl del driver amdgpu di Linux (DRM
3.46) che usano radeonsi (OpenGL) e radv (Vulkan): buffer nella memoria video
o del computer, GEM_VA, contesti, CS sul ring grafico, fence. Il lavoro lo fa
il driver `amdgpu`. Le parti comuni a i915 (sync object, dma-buf) sono in
`linux/drm_core.rs`. `gpu amd-prova` registra una Navi 21 finta che non
esegue nulla. Su di essa Mesa 25.2 (pacchetti di Ubuntu 24.04) apre il
dispositivo, compila gli shader, invia il lavoro e ne aspetta la fine con
radv e con radeonsi; che i disegni escano giusti può dirlo solo una scheda
vera. `scripts/linux/amdgpu-test.c` (in `scripts/test-linux.sh`) controlla
gli ioctl di entrambe le interfacce.

Manca: l'accelerazione per NVIDIA (`nvgpu` accende solo i monitor), la prova di `intelgpu` e `amdgpu` su computer veri,
e i buffer dma-buf senza copie.

`make test-win3d` (a mano, non nelle 14 suite: vuole l'immagine con Wine
e ci mette circa 8 minuti) avvia `scripts/compat/d3dtest.c`, un programma
Windows che disegna un triangolo giallo su fondo blu con OpenGL, Direct3D 9
e Direct3D 11, pulisce un quadrato con Direct3D 12 ed elenca i dispositivi
Vulkan. Controlla i colori che il programma rilegge da ciò che ha disegnato
e quelli sullo schermo, nella finestra di justOS (`build/win3d-test/` tiene
le schermate). Limiti: è tutto disegnato dal processore, quindi i giochi 3D
recenti vanno lenti (in QEMU con 4 processori il triangolo fa circa 60
fotogrammi al secondo a 256×256); il kernel non attiva ancora AVX (salva
solo lo stato SSE), quindi llvmpipe lavora a 128 bit invece che a 256.

**.NET e HTML: Wine Mono e Wine Gecko.** `tools/linux/wineaddons.sh` mette
nell'immagine Wine Mono 9.4.0 e Wine Gecko 2.47.4 (a 64 e a 32 bit), le
versioni che Wine 10.0 chiede, scaricate da dl.winehq.org e controllate con
lo SHA-256 (gli `.msi` della stessa versione hanno le somme scritte in
`appwiz.cpl` di Wine). Stanno in `/usr/share/wine/mono` e
`/usr/share/wine/gecko`, dove Wine li cerca per primi e li usa senza
copiarli nel disco `C:`; `/usr/share/wine/ADDONS` dice licenze (Mono: LGPL,
MIT, MS-PL, zlib; Gecko: MPL 2.0, tutte permettono di ridistribuirli) e
dove sono i sorgenti. Una facciata di Mono ha un nome più lungo dei 56 byte
di JustFS e resta fuori (`System.Security.Cryptography.Encryption.ECDiffieHellman.dll`,
per un'API che Mono non ha). Provati: un programma .NET da console a 64 e a
32 bit e uno WinForms (`scripts/compat/wftest.cs`, una finestra con
un'etichetta e un pulsante), e una pagina HTML in Wine Internet Explorer
(Gecko, cioè `mshtml`, che usano anche i programmi con pagine dentro). I
prefissi fatti prima, con `mscoree` e `mshtml` spenti, li riaccendono quando
wineboot rilegge il `wine.inf` nuovo.

Al kernel è servito leggere i file per intero: `read` e `pread` si
fermavano a 1 MiB per chiamata. È permesso, ma Linux legge i file normali
fino in fondo e Wine ci conta: le DLL con un allineamento dei file più
piccolo di una pagina le carica leggendo ogni sezione con un solo `pread`,
e la parte dopo il primo MiB restava a zero. Così libmono (3 MiB di codice)
partiva su zeri, `7z.dll` di 7-Zip non si caricava (STATUS_ILLEGAL_INSTRUCTION)
e Notepad++ si fermava all'avvio.

**Caratteri come quelli di Windows.** Con Wine arrivano Liberation (stesse
misure di Arial, Times New Roman e Courier New), Carlito (Calibri) e
Caladea (Cambria), e `winelook.py` li sostituisce a quei nomi in ogni
prefisso: i testi impaginati per Windows tengono le righe, e le finestre
che mettono il testo in caselle di misura fissa non lo tagliano. Il resto
dell'interfaccia resta in Allo. Lucida Console e Consolas vanno
su DejaVu Sans Mono.

**La rete vista dai programmi.** I socket netlink di Linux (`AF_NETLINK`,
`NETLINK_ROUTE`) rispondono con le interfacce (`lo` e una `ethN` per
scheda di rete) e i loro indirizzi IPv4 (`system/kernel/src/linux/netlink.rs`).
Li usano `getifaddrs` e `if_nameindex` della glibc, e attraverso loro
`nsiproxy` di Wine (GetAdaptersAddresses, NetworkInterface di .NET): prima
`if_nameindex` dava NULL e Wine ci leggeva dentro a ogni avvio. Per le
rotte `nsiproxy` legge `/proc/net/route` (e `ipv6_route`, `arp`), che il
kernel scrive dalle stesse interfacce: senza, GetAdaptersAddresses con i
gateway rispondeva ERROR_NOT_SUPPORTED, e Steam e Chromium non trovavano
nessuna scheda di rete.

**Programmi a 32 bit.** Wine li esegue nel suo modo "nuovo WoW64": il
caricatore resta a 64 bit e passa al codice a 32 bit cambiando segmento,
senza librerie Linux a 32 bit. Servono solo le DLL a 32 bit, che
`tools/linux/debroot.py` prende dal pacchetto `libwine` per i386 della stessa
versione (controllando lo SHA-256) e mette in
`/usr/lib/x86_64-linux-gnu/wine/i386-windows`. Il kernel fa la sua parte
con i selettori di Linux (0x23 codice a 32 bit, 0x2b dati, 0x33 codice a
64 bit), tre descrittori TLS per thread (`set_thread_area`, anche da
`int 0x80`) e i registri di segmento salvati a ogni cambio di thread
(`arch/gdt.rs`, `linux/thread.rs`).

```
./wine64 C:\windows\syswow64\cmd.exe /c echo ciao     console, a 32 bit
./wine64 C:\windows\syswow64\notepad.exe              con finestra, a 32 bit
```

Provati: `cmd` e il Blocco note a 32 bit. Un programma con licenza chiede
l'accesso con l'account di chi lo usa, come su Windows: justOS non aggira
nessun controllo.

**AutoCAD 2027.** L'installatore web arriva molto avanti: mostra la sua
finestra con la barra, estrae ODIS (trova le sue librerie grazie al
`privatePath` di `Setup.exe.config`, vedi `tools/linux/winentdll.sh`),
controlla le firme di Autodesk e avvia l'installatore vero (`Installer.exe`,
DDA). La sua interfaccia, un'app Electron, si chiude pochi secondi dopo aver
cominciato a disegnarsi, e l'installazione si ferma lì. Per arrivarci il
kernel ha imparato quello che il server di Wine usa per leggere e scrivere la
memoria dei programmi Windows (ReadProcessMemory e WriteProcessMemory, che
la sandbox di Chromium usa per preparare i suoi processi): `ptrace`,
`SO_PASSCRED` e `prctl(PR_SET_PTRACER)`. In più `mmap` accetta le riserve
enormi di Chromium (1,3 TiB di indirizzi, liberati saltando le tabelle
vuote) e `int3` arriva come eccezione di breakpoint invece che come
protezione generale. I giornali dell'installatore sono in
`C:\users\root\AppData\Local\Autodesk\ODIS` (`Setup.log`, `DDA.log`,
`DDA-UI.log`).

**Browser e programmi di messaggi.** Chromium (l'installatore di
ungoogled-chromium) si installa e apre le sue pagine, anche con
`--disable-gpu`: senza scheda grafica il suo processo GPU si fermava e la
finestra restava nera, e `tools/linux/wine/ntdll-chromium-nogpu.patch` fa
disegnare Chromium, Chrome ed Edge nel processo del browser (riconosciuti
anche quando lo snapshot di V8 sta nella cartella col numero di versione).
Telegram Desktop si installa (`/VERYSILENT`) e arriva alla schermata di
benvenuto: si chiudeva subito perché all'avvio crea un
`Windows.Storage.Streams.DataWriter`, una classe WinRT che Wine 10.0 non ha
(`windows-storage-datawriter.patch`, che tiene in memoria quel che si
scrive). Zoom Workplace (l'MSI a 64 bit) mostra la sua finestra per entrare
in una riunione; le tre finestre di aiuto di un pixel che apre non
compaiono più sullo schermo.

**Programmi Electron (Visual Studio Code, Discord).** Electron chiede a
DirectWrite il carattere di sistema; DirectWrite di Wine costruiva la sua
raccolta solo dall'elenco dei caratteri del registro, che nomina i soli
caratteri di Wine, e Chromium, non trovando né quello né un ripiego,
richiedeva il carattere di sistema all'infinito finché lo stack finiva
(0xC00000FD all'apertura della prima finestra). Con
`tools/linux/wine/newer/dwrite.patch` la raccolta prende anche i
caratteri copiati in `C:\windows\Fonts` (DejaVu, Liberation, Carlito,
Caladea, Allo): Electron com'è pubblicato apre la sua finestra, e Visual
Studio Code (l'installatore per utente, `/VERYSILENT`) si installa e apre
l'editor. Visual Studio Code tiene i file di Chromium in una cartella col
nome della sua build accanto a `Code.exe`: `ntdll-chromium-nogpu.patch` lo
riconosce anche lì e lo fa disegnare senza scheda grafica.

**Steam.** L'installatore ufficiale (a 32 bit, `SteamSetup.exe /S`) si
installa da solo; Steam si aggiorna dalla rete, si riavvia e avvia la sua
interfaccia (`steamwebhelper`, anche lei Chromium, in CEF). Il suo processo
GPU si fermava tre volte e Steam chiudeva l'interfaccia: ora la patch
`ntdll-chromium-nogpu.patch` riconosce anche i programmi CEF (`libcef.dll`
accanto all'eseguibile) e l'interfaccia resta su. Il client accetta la
connessione WebSocket della sua interfaccia solo se la trova nella tabella
TCP (`GetExtendedTcpTable`, che Wine riempie da `getsockname` e
`getpeername`) con entrambi i capi: il kernel dava come indirizzo locale di
una connessione sul loopback quello della rete invece di 127.0.0.1, Steam la
rifiutava ("Connection rejected") e mostrava "Errore di trasporto
inatteso". Le scritte dell'interfaccia non si vedevano: Chromium 126 (quello
di Steam) chiede a DirectWrite una famiglia di riserva tra Arial, Segoe UI,
Microsoft Sans Serif, Times New Roman e Courier New, e se non ne trova
nessuna disegna il testo invisibile. `winelook.py` ora scrive queste
famiglie anche in `HKCU\Software\Wine\Fonts\Replacements`, che il
DirectWrite di Wine legge: Arial diventa Liberation Sans, Segoe UI diventa
Allo, e così via (`scripts/gui/fontpage4.steps`). La finestra di accesso di
Steam si apre in italiano con tutte le scritte, il codice QR e i campi per
nome e password (`scripts/gui/winapps25.steps`).

**Epic Games Launcher.** L'installatore MSI ufficiale si installa da solo
(`msiexec /i ... /qn`); il launcher scarica il suo aggiornamento e lo fa
applicare al servizio "Epic Games Updater". Wine avviava i servizi in una
window station a parte, dove ha solo il suo driver vuoto e nessun formato
di pixel OpenGL: il servizio (un programma Unreal con Direct3D) si fermava
e il launcher riscaricava l'aggiornamento all'infinito. Con
`services-desktop-display.patch`, quando c'è uno schermo i servizi girano
sulla scrivania con le sue variabili (`WAYLAND_DISPLAY`, `XDG_RUNTIME_DIR`):
l'aggiornamento si applica, il launcher ripartito installa Epic Online
Services e apre la finestra di accesso a Epic Games, in italiano
(`scripts/gui/d3d9.steps`).

**Microsoft 365 (Office).** L'installatore Click-to-Run (`OfficeSetup.exe`)
scarica e installa Word, Excel, PowerPoint e gli altri programmi
(`scripts/gui/office12.steps`). Word si apre, ma non riesce a verificare la
licenza: le licenze che Office installa (`Licenses16`, file `.xrm-ms`)
passano dal servizio licenze di Windows (SPP), che Wine non ha. `sppc`
risponde che non ci sono licenze (`sppc-licenses.patch`,
`sppc-licensing-status.patch`); concedere il diritto senza le loro regole fa
chiudere Word (`scripts/gui/office13.steps`). Con l'attivazione per computer
condivisi (`HKLM\SOFTWARE\Microsoft\Office\ClickToRun\Configuration`,
`SharedComputerLicensing=1`), che usa l'account invece di SPP, Word apre
"Documento1" e la finestra "Accedi per configurare Office"
(`scripts/gui/office16.steps`); senza accesso si chiude. PowerPoint fa lo
stesso: apre la sua Home con "Presentazione vuota" e i modelli, poi la
richiesta di accesso (`scripts/gui/office18.steps`). Resta da provare
l'accesso con un account Microsoft 365 aziendale; i piani personali non
hanno questa modalità.

Le finestre di Office hanno la cornice di justOS e nessun'altra. Le
finestre principali di Word, Excel e PowerPoint disegnano la loro barra
del titolo: la cornice prende il suo colore e sotto il contenuto non c'è il
pannello del desktop, che negli angoli (più arrotondati di quelli del
pannello) si vedeva come un arco grigio. L'installatore e le altre
finestre di Wine senza barra del titolo perdono la cornice 3D di Windows
(una riga chiara a sinistra e in alto, tre scure a destra e in basso), che
justwl riconosce dai colori di `winelook.py`; i segni invisibili di
direzione del testo che Office mette nei titoli (U+202A, U+202C) non
compaiono più come «?» (`scripts/gui/office20.steps`). Senza KVM
l'installatore web scarica troppo lentamente: `scripts/gui/office19.steps`
installa da una copia locale dei file con l'Office Deployment Tool.

**Firefox, Thunderbird, Brave, Krita, Everything, Java, Node.js, OBS Studio.** Gli
installatori ufficiali (gli MSI di Mozilla con `/qn`, gli altri con `/S`)
finiscono senza errori; Firefox apre il suo benvenuto, Thunderbird la
configurazione dell'account, Krita la pagina iniziale, Everything la sua
finestra, e `node.exe` esegue uno script (`scripts/gui/winapps33.steps`). Java
(l'MSI di Temurin 21) dice la sua versione; avvisava che la chiamata
`GetProcessGroupAffinity` non c'era (`kernelbase-process-group-affinity.patch`,
`scripts/gui/winapps37.steps`, senza più l'avviso).
OBS Studio si avvia e mostra il suo avviso che sotto Wine alcune funzioni
sono limitate; con "Avvia comunque" si apre la finestra principale con la
configurazione guidata (`scripts/gui/winapps38.steps`). Si fermava su
`D3DKMTSetProcessSchedulingPriorityClass`, che in Wine mancava
(`gdi32-d3dkmt-scheduling-priority.patch`), e l'anteprima restava senza
swap chain perché `GetFrameLatencyWaitableObject` delle swap chain D3D11
dava NULL (`dxgi-swapchain-frame-latency-waitable.patch`). L'installatore di Brave senza opzioni arriva a
"Installazione completata" e mette il browser in `C:\Program
Files\BraveSoftware`; Brave apre la sua pagina "Nuova scheda"
(`scripts/gui/winapps35.steps`). Con `--system-level` l'installatore si
ferma invece con l'errore 0x80040c01.

**GIMP, Audacity, KeePassXC, ShareX, Python, Git.** Gli installatori
ufficiali finiscono senza errori (Inno Setup con `/VERYSILENT`, gli MSI con
`/qn`, Python con `/quiet InstallAllUsers=1`). GIMP 3.0.4 cerca i plug-in
al primo avvio (alcuni minuti) e poi apre la finestra con "Benvenuti a
GIMP"; Audacity apre il progetto vuoto con la domanda sugli aggiornamenti,
KeePassXC la pagina per creare o aprire un database, ShareX il suo
benvenuto. `python.exe` (3.13) importa `ssl` e `sqlite3`, `git.exe` dice
la sua versione (`scripts/gui/winapps39.steps`, `scripts/gui/winapps40.steps`).

**LibreOffice, VLC.** L'MSI di LibreOffice 25.2 si installa con `/qn`; al
primo avvio LibreOffice si riavvia da solo alcune volte ("LibreOffice
Update") e poi apre Writer con il dialogo "Lo sapevi?", sia con Skia
predefinito sia con `SAL_SKIA=raster` (`scripts/gui/winapps41.steps`).
L'installatore NSIS di VLC 3.0.21 non va salvato come `vlc.exe`: controlla
se `vlc.exe` è in esecuzione, trova sé stesso e chiude senza copiare nulla.
Salvato come `vlcsetup.exe` finisce con `/S` e VLC apre la finestra
"Lettore multimediale VLC" (`scripts/gui/winapps44.steps`); anche lo zip
funziona.

**ONLYOFFICE, HandBrake, Joplin.** ONLYOFFICE Desktop Editors si installa
con `/VERYSILENT` e apre la pagina iniziale con Documento, Foglio di
calcolo, Presentazione e PDF (`scripts/gui/winapps45.steps`). HandBrake
(WPF) chiede il runtime desktop di .NET 10: con quello installato
(`/install /quiet`) apre la sua finestra principale, nel suo aspetto scuro
(il prefisso dice a Windows che il tema è scuro, `winelook.py`). Joplin (Electron)
rifiuta gli switch che non conosce ("Unknown flag:
--disable-gpu-compositing"), tranne `--disable-gpu`, e smette di leggerli
alla prima parola senza trattino: `ntdll-chromium-nogpu.patch` gli passa
gli altri due scritti con la barra (`/in-process-gpu`), che Chromium accetta
su Windows, e Joplin apre i suoi taccuini (`scripts/gui/winapps46.steps`,
`scripts/gui/winapps47.steps`).

**Spotify, Slack, Notion, Obsidian.** Ognuno si installa col suo
installatore (Spotify con `/silent`, Slack con `-s`, Notion e Obsidian con
`/S`) e apre la sua finestra: Spotify la pagina iniziale con l'accesso e il
codice QR, Slack e Notion l'accesso, Obsidian la scelta del vault
(`scripts/gui/winapps32.steps`).

**Discord.** L'installatore ufficiale crea la cartella `Discord Inc` del menu
Start: Windows toglie il punto finale dai nomi ("Discord Inc."), Wine non lo
faceva e la cartella restava irraggiungibile (`ntdll-trailing-dots.patch`).
Electron legge i collegamenti che Discord crea, con le loro proprietà
(`AppUserModelID`, `shell32-shelllink-propertystore.patch`). Con
l'installatore normale Discord si aggiorna, apre la sua finestra e mostra
l'accesso con e-mail, password e codice QR, e apre Firefox per il passaggio
dal browser (`scripts/gui/winapps31.steps`). L'installatore con `--silent`
ha un errore noto anche su Windows ("InconsistentInstallerState"): Discord si
avvia comunque con `Discord.exe --squirrel-firstrun`.

**Direct2D e DirectWrite.** Sono quelli di Wine 11.23, costruiti dentro Wine
10.0, con quello che nessun Wine fa (`tools/linux/wine/newer/`): i 64 effetti
di Windows 10 (sfocature, ombre, luci, matrici di colore, trasformazioni,
fusioni, istogramma, tabelle di colore 3D) e quelli del programma, con i suoi
shader di pixel e di calcolo; i livelli con maschera; i modi di fusione e di
composizione; i gradienti in spazio lineare, i pennelli su maschere e reti di
triangoli; le linee tratteggiate con punte e giunzioni; unione, intersezione,
differenza, contorno e allargamento delle forme; i profili ICC dei contesti
di colore. Mancano ancora l'inchiostro, le reti di sfumatura, l'SVG, i
metafile e la stampa. `scripts/gui/src/d2deffects.cpp` li prova uno per uno,
guardando i pixel. Con questo DirectWrite i programmi con Qt 6.11 (KeePassXC
2.8) mostrano il testo.

**Finestre minimizzate.** Il driver Wayland di Wine 10 non chiedeva mai di
minimizzare una finestra: una finestra minimizzata dal suo programma (il
suo pulsante, `ShowWindow(SW_MINIMIZE)`, o `start /min`) restava sullo
schermo come la sua barra del titolo ridotta, una cornice vuota di 160x24
(WinMerge, Paint.NET, Epic Games Launcher).
`winewayland-minimize.patch` la minimizza sul desktop
(`xdg_toplevel.set_minimized`); dal dock torna com'era, e il programma lo
sa (`SC_RESTORE`). Una finestra aperta già minimizzata prende la misura del
programma quando torna; una che il programma ripristina da sé (dall'icona
nella barra) torna sul desktop.

**Programmi solo per Windows.**

| Programma | Su justOS |
|---|---|
| 7-Zip, Notepad++, WinSCP, PuTTY | si installano e si aprono, bordi giusti |
| ShareX, Flow Launcher, ScreenToGif (WPF, .NET 8) | si aprono; ScreenToGif e Flow Launcher disegnano la propria barra del titolo (`OWN_TITLE`) |
| PowerShell 7 | la console funziona |
| Paint.NET 5.2 | chiede Windows 10 21H2: Wine dice ora 22H2 (`windows10-22h2.patch`); disegna la sua interfaccia con gli effetti di Direct2D e le animazioni di Windows (`uianimation-animate.patch`), e la tela con Windows.UI.Composition (`winui3-windows-ui-composition.patch`): si apre, con la tela e le finestre degli strumenti, ognuna al suo posto sopra la principale (`scripts/gui/paintnet.steps`) |
| WinMerge 2.16 | si apre, con titolo e menu disegnati da sé |
| Rainmeter | si installa e mostra il benvenuto e le skin |
| Ditto | si installa |
| OBS Studio 31 | mostra "Rilevato Wine" (OBS lo dice da sé); "Avvia comunque" va avanti |
| iTunes 12.13 (64 bit) | `iTunes64Setup.exe /quiet` si ferma (-1): estratto (`cabextract`), `iTunes64.msi` si installa da solo (`AppleMobileDeviceSupport64.msi` no: 1603, sono driver di dispositivo) e iTunes si apre sulla licenza |
| Epic Games Launcher | si installa; senza rete verso i server di Epic resta sulla finestra iniziale |
| Autodesk Fusion | con WebView2 installato prima (offline: l'installatore completo lancia quello di Edge, che fallisce con 0x80040c01) si installa; parte e mostra «Inizializzazione – Autodesk Fusion» con la barra. Usa la sua ICU (`icuuc.dll` con le funzioni C++: Wine ora preferisce quella del programma) e `bcp47langs.GetUserLanguages` (`bcp47langs-user-languages.patch`); poi la finestra si chiude durante l'inizializzazione |
| Windows Terminal | esce subito: vuole XAML di WinRT |
| PowerToys 0.103 | si installa e parte, poi dice di non riuscire a caricare un suo modulo (`PowerToys.FindMyMouse.dll`): in prova (`scripts/gui/winapps53.steps`) |
| UniGetUI | si installa e apre la sua finestra; non trova sorgenti di pacchetti (niente winget), quindi l'elenco resta vuoto (`scripts/gui/winapps52.steps`) |
| Rufus 4.16 | si apre; non vede chiavette (0 dispositivi), scriverne una non è provato |
| KeePassXC 2.8, qBittorrent 5.3 (Qt 6.11) | si aprono e scrivono il loro testo (`scripts/gui/winapps51.steps`) |

Una finestra di un programma che si chiude male (KeePassXC) non resta più
sul desktop: justwl guarda ogni due secondi se il processo c'è ancora.

## Programmi Java e app Android

Le app Android e i programmi Java compilati per Android sono bytecode
**Dalvik** (file `.dex`, da soli o dentro un `.apk` o un `.jar`). Li esegue
`dalvik` (`system/apps/dalvik`), un interprete scritto da zero
(`system/libs/justdex`): legge il file DEX, esegue le istruzioni Dalvik e
fornisce la parte della libreria Java e del framework Android che serve.

```
Basics.dex                 un programma Java con main(): scrive nel Terminale
dalvik Input.dex           lo stesso, scritto per esteso
SelfTest.apk               un'app Android: si apre nella sua finestra
```

Un doppio clic su un `.apk` apre l'app nella sua finestra; un `.dex` o un
`.jar` parte nel Terminale. justOS riconosce il formato dai primi byte
(`dex\n` o un archivio zip con `classes.dex`).

| Area | Su justOS |
|---|---|
| linguaggio | tutte le istruzioni Dalvik: classi, interfacce, eccezioni con `try`/`catch`, array multidimensionali, `switch`, enum, classi interne e anonime |
| `java.lang` | `String`, `StringBuilder`, i tipi incapsulati, `Math`, `System`, `Character`, `Thread` (eseguito subito, non in parallelo), le eccezioni con lo stesso messaggio della JVM |
| `java.util` | liste, insiemi, mappe (anche ordinate), code, `Stack`, `Arrays`, `Collections`, `Random` (gli stessi numeri della JVM), `Scanner`, `Objects` |
| testo | `String.format`, espressioni regolari (`matches`, `split`, `replaceAll`), `BufferedReader` sulla tastiera |
| Android | `Activity` (anche `AppCompatActivity`) con il ciclo di vita, `TextView`, `Button`, `EditText`, `CheckBox`, `ProgressBar`, `ImageView`, `LinearLayout` e altri gruppi, `Toast`, `Handler`, `Log`, `Color` |
| layout e risorse | `setContentView(R.layout.…)`: i layout in XML binario dell'`.apk` diventano viste (anche `<include>`, `<merge>` e le viste dell'app stessa), con `id`, `text`, `hint`, `textSize`, `textColor`, `textStyle`, `background`, `padding`, `gravity`, `orientation`, `visibility`, `enabled`, `checked`, `max`, `progress`, `tag` e `onClick`; `findViewById`; `LayoutInflater` e `View.inflate`; dalla tabella `resources.arsc` stringhe (anche con `getString(id, args…)` e i plurali), colori, dimensioni, numeri, valori sì/no e array, scegliendo la configurazione predefinita, poi l'italiano o l'inglese; `getIdentifier` e `getResourceEntryName` |

Le finestre delle app hanno l'aspetto di justOS, just UI: la barra con il
titolo, i pulsanti a pillola (bianchi quelli attivi), i campi di testo e le
spunte di just UI; i controlli sono disposti come li dispone Android. Esc torna
indietro (`onBackPressed`), Tab passa da un campo all'altro. Se l'app si
ferma con un'eccezione, compare la scheda "*app* si è arrestata".

Il test `basics_print_what_java_prints` controlla che un programma di prova
scriva esattamente quello che scrive una JVM vera.
`an_activity_from_an_xml_layout` apre `tests/Layout.apk`, un'app impacchettata
da `aapt` con il suo layout e le sue risorse, e controlla le viste che ne
escono; `make test-compat` la apre anche dentro justOS.

Com'è fatto: `system/libs/justdex/src/dex.rs` (il formato DEX),
`interp.rs` (le istruzioni), `java.rs` (la libreria Java), `text.rs` (numeri,
`format` ed espressioni regolari), `android.rs` (le viste e le attività),
`res.rs` (XML binario e `resources.arsc`) e
`system/apps/dalvik/src/screen.rs` (il disegno delle finestre).

### Verso Android vero: binder

`dalvik` basta alle app semplici. Le app vere vogliono il loro sistema:
ART, il framework e i servizi di Android, che parlano tra loro con
**binder**. Il kernel ha il driver binder di Linux (protocollo 8, a 64 bit;
`system/kernel/src/linux/binder.rs`), con i dispositivi `/dev/binder`,
`/dev/hwbinder` e `/dev/vndbinder`: il context manager (servicemanager),
transazioni a due vie e one-way (in fila per oggetto), chiamate annidate
che tornano al thread che aspetta, oggetti e handle con i loro conteggi
(`BR_INCREFS`, `BR_ACQUIRE` e i rilasci), descrittori installati in chi
riceve, buffer con puntatori (scatter-gather), notifiche di morte, la
richiesta di thread nuovi (`BR_SPAWN_LOOPER`) e `poll` sul dispositivo.
`make test-linux` lo prova con due processi (`scripts/linux/binder-test.c`).

Accanto c'è **`/dev/ashmem`**, la memoria condivisa di Android (libcutils la
usa ancora al posto di `memfd`): una regione con nome e dimensione, mappata
da chi riceve il descrittore, con la maschera dei permessi che li può solo
togliere (`system/kernel/src/linux/ashmem.rs`, provata da
`scripts/linux/ashmem-test.c`). Le aree delle proprietà di sistema sono file
mappati `MAP_SHARED`: init le scrive, gli altri processi le mappano in sola
lettura e aspettano i cambi con un futex nelle stesse pagine
(`scripts/linux/mapshared-test.c`). Sono i primi pezzi per eseguire
un'immagine di sistema Android sopra lo strato Linux, come fa Waydroid.

### App Android vere: Android Translation Layer

Per le app che `dalvik` non regge (temi e stili, immagini, liste come
`RecyclerView`, librerie AndroidX vere, codice nativo)
c'è l'**Android Translation Layer** (ATL): il runtime di Android (ART)
con il framework riscritto sopra GTK 4, così ogni app è una finestra
Wayland come le altre. È il pacchetto di Alpine Linux con tutto quello che
gli serve (musl, GTK 4, Mesa *llvmpipe*), circa 200 MB compressi:
`tools/linux/atl.sh` costruisce l'archivio e controlla le firme di Alpine,
che si scompatta in `/opt/android`. Da lì un doppio clic su un `.apk` lo
apre con `atl-run` (`tools/linux/atl/atl-run.c`), che entra nella cartella
come un contenitore (`unshare`, mount bind e `chroot`); senza ATL l'`.apk`
va a `dalvik` come prima.

Perché ART giri, il kernel fa quello che fa Linux in alcuni punti delicati:
`MAP_32BIT` mette la memoria tra 1 e 2 GiB (ART ci tiene gli oggetti
Java, con indirizzi a 32 bit), `mremap` su un indirizzo libero risponde
`EFAULT` (ART lo usa per cercare spazio), `process_vm_readv` legge la
memoria del processo stesso (il gestore di `SIGSEGV` di ART trasforma
così un puntatore nullo in `NullPointerException`) e `pwritev2` scrive i
file compilati da `dex2oat`. Il primo avvio compila il runtime in
`~/.cache/art`: circa un minuto, poi le app partono subito.

L'app di prova `tools/linux/atl/hello` (un testo e un pulsante che conta)
si apre nella sua finestra e risponde ai clic. Le app che usano parti del
framework che ATL non ha ancora si fermano con `NoSuchMethodError`:
justOS Connect, per esempio, ne usa una ventina (interruttori, appunti,
notifiche, multicast).

Per questo `atl.sh` ricompila la parte Java di ATL (`api-impl.jar`) dai
sorgenti, allo stesso commit del pacchetto di Alpine (lo legge
dall'APKBUILD), aggiungendo i metodi di `tools/linux/atl/api-stubs.java`
(per esempio `Window.setExitTransition`, che mancava a Markor) con
`tools/linux/atl/apistubs.py`. `tools/linux/atl/apicheck.py` legge i dex
di un'app e quelli di ATL e risolve ogni metodo e campo che l'app usa,
come farebbe ART: stampa quelli che mancano, cioè i `NoSuchMethodError`
che l'app potrebbe incontrare. Il workflow *App Android*
(`.github/workflows/atl.yml`) costruisce l'archivio, lo allega a una
release e fa il controllo sulle app del test grafico
(`scripts/gui/android.steps`).

Le cache che i pacchetti di Alpine creano installandosi (il database
MIME, la cache dei loader di `gdk-pixbuf`, gli schemi di GSettings, le
cache di font e icone) `atl.sh` le crea nella cartella con `chroot`:
senza, nessuna immagine si decodificava e le app restavano senza icone o
si fermavano sui drawable. Anche il resto del sistema conta: GLib chiede al kernel le rotte
(`RTM_GETROUTE` via netlink) e senza una rotta predefinita dice alle app
che sono offline; e le immagini (`gdk-pixbuf` con glycin) si decodificano
senza la sandbox di glycin, perché l'app è già chiusa nel suo
contenitore.

Altre correzioni, in `tools/linux/atl/api-impl.patch` (applicata ai
sorgenti di ATL prima di compilarli) e in `atl.sh`:

- **Rete.** Senza systemd il monitor di rete che GLib sceglie dice sempre
  "offline": `atl-run` usa quello netlink (`GIO_USE_NETWORK_MONITOR`), e
  `ConnectivityManager` chiama i callback (`onAvailable`…) che le app
  aspettano per sapere di essere online. `atl-netcheck`, nella cartella,
  stampa cosa vede GLib.
- **HTTPS.** Il TLS delle app (wolfJSSE) cerca le autorità fidate in
  `/etc/ssl/certs/java/cacerts`, un KeyStore JKS: `atl.sh` lo scrive dal
  pacchetto dei certificati (`tools/linux/atl/CaStore.java`). Senza,
  ogni connessione falliva (`certificate verify failed`) e NewPipe si
  chiudeva all'avvio.
- **Immagini.** `BitmapFactory` decodifica con GTK invece che con
  `gdk-pixbuf`, che qui non ha il loader PNG: prima ogni bitmap era vuota e
  KeePassDX si fermava su un drawable `<bitmap>`. Le immagini WebP, che
  GTK non legge, passano da `dwebp` (pacchetto `libwebp-tools`) e diventano
  PNG: le miniature di NewPipe restavano grigie.
- **TextClock** mostra l'ora e la tiene aggiornata: la pagina principale
  di Fossify Clock era vuota. `atl-run` scrive in `/etc/timezone` del
  contenitore il fuso del sistema, e `atl.sh` aggiunge il file `tzdata`
  di Android (`tools/linux/atl/ZoneData.java`, dalle regole dei fusi del
  JDK) che ART non trovava: senza, le app restavano in UTC. `atl-run` fa
  anche disegnare GTK con cairo (`GSK_RENDERER`): con GL le cifre grandi
  dell'orologio erano rettangoli bianchi.
- **Sessioni TLS.** `wolfssljni-hostdex.jar` è ricompilato con
  `tools/linux/atl/wolfssljni.patch`: cambiare il timeout di una sessione
  già liberata lanciava `IllegalStateException` e F-Droid si chiudeva
  dopo aver scaricato l'indice.
- **Foto, musica e video (MediaStore).** `content://media/...` è un
  indice delle cartelle dell'utente (Immagini, Video, Musica, Scaricati,
  Documenti, Scrivania, da `~/.config/user-dirs.dirs`) e dei file nella
  home: filtri SQL semplici (`=`, `LIKE`, `IN`, `AND`/`OR`…), ordinamento,
  `LIMIT`, `GROUP BY` e `count(*)`, anche con le query a `Bundle`. Le app
  possono salvare (`insert`, poi `openOutputStream`), rinominare ed
  eliminare, e le cartelle pubbliche (`Pictures`, `DCIM`, `Music`,
  `Download`…) sono quelle dell'utente. Prima ogni richiesta apriva una
  finestra per scegliere un file e Fossify Gallery non trovava foto.
- **Asset.** Gli stream degli asset passavano a `lseek` le costanti di
  Java (`mark()` tornava all'inizio del file): il lettore PEM di
  BouncyCastle falliva e Organic Maps si chiudeva; c'è anche `SizeF`.
- **Layout.** Un `ViewTreeObserver` solo finché la view non è in una
  finestra: i listener `onGlobalLayout` aggiunti prima andavano persi e il
  mese di Fossify Calendar restava vuoto. Il `Canvas` di una view ha le
  dimensioni della view (Fossify Calendar disegnava la griglia del mese
  in uno spazio largo zero), e un `RenderNode` tiene la posizione separata
  dalla traslazione: le parti delle schermate Compose di Thunderbird
  finivano una sopra l'altra.
- **Disegno.** Le matrici del `Canvas` arrivano a GTK come traslazione,
  rotazione e scala: una matrice qualsiasi per GTK è 3D, e il renderer
  cairo la disegnava come un rettangolo rosa (le miniature di Fossify
  Gallery). `LinearGradient`, `RadialGradient`, `SweepGradient`,
  `BitmapShader` e `ComposeShader` disegnano davvero (il logo di
  Thunderbird era nero), e `getPixel`/`setPixel` di `Bitmap` leggono e
  scrivono i colori nell'ordine giusto senza chiudere l'app.
- **Permessi.** `requestPermissions` risponde all'app
  (`onRequestPermissionsResult`, con la pausa e la ripresa dell'attività
  come su Android), e le app scritte per prima di Android 6 hanno i
  permessi dall'installazione, tranne fotocamera e microfono: Organic
  Maps restava fermo sulla schermata iniziale. `Environment` risponde
  anche alle domande sulle cartelle esterne.
- **Fotocamera.** `android.hardware.Camera` (la prima API di Android) usa
  le webcam del sistema da `/dev/videoN` (V4L2): anteprima disegnata sulla
  `SurfaceView`, immagini NV21 a `onPreviewFrame` (anche con i buffer
  dell'app), `takePicture` in JPEG, `YuvImage.compressToJpeg`. Il codice
  è in `tools/linux/atl/camera.patch` (Java, con un codificatore JPEG) e
  `tools/linux/atl/atl-camera.c` (`libatl_camera.so`). Il sistema chiede
  il permesso la prima volta che l'app apre la fotocamera. La nuova API
  (`camera2`, usata da CameraX) non c'è ancora. `scripts/uvcemu.py
  --ean13` fa vedere un codice a barre alla webcam emulata.
- `atl-run --exec programma` esegue un programma qualsiasi nel contenitore
  (per le diagnosi); `busybox --install` ci mette i comandi di base.

## Installare programmi

Il Negozio (`sys:/store`) ha, nella categoria *Sviluppatori*, due programmi
Linux liberi già compilati (vedi `sys:/store/SOURCES.md` per sorgenti e
licenze). Si installano dall'app Negozio o con il comando `install`, che li
copia in `sys:/apps`, da dove si avviano per nome:

```
install                    elenca i programmi disponibili
install busybox            installa BusyBox (decine di comandi Unix)
install lua                installa l'interprete Lua
uninstall lua              lo toglie
```

[BusyBox](https://busybox.net/) è un programma solo che, a seconda del nome con
cui lo si chiama, diventa uno di decine di comandi Unix. Dopo `install busybox`,
justOS mette a disposizione quei comandi (`cat`, `grep`, `wc`, `seq`, `sort`,
`ash`…): digitandone uno, la shell avvia `busybox` passandogli quel nome. I
comandi propri di justOS (per esempio `ls`) hanno la precedenza.

### Programmi dal sito di chi li fa: Blender

Alcuni programmi del Negozio non vengono dall'archivio di Debian ma dal
sito di chi li fa, come archivio `.tar.xz` già compilato: oggi
[Blender](https://www.blender.org/) 5.2 LTS, nella categoria
*Creatività*. Nel catalogo (`rootfs/system/store-catalog.json`) la voce ha
`tarball` (l'indirizzo), `sha256` e `bytes` (per controllare quello che
arriva), `needs` (le librerie di Debian che servono, installate prima se
mancano), `file` (il programma dentro l'archivio) e `desktop`.

Con «Installa» (o `install blender` dal Terminale, `store.rs`,
`install_tarball`) il Negozio:

1. installa con `dpkg` i pacchetti di `needs` che mancano (per Blender
   `libSM`, `libXt`, `libOpenGL`; Mesa c'è già);
2. scarica l'archivio (384 MB) in `sys:/home/.cache/store`, a pezzi da
   1 MiB, e ne controlla dimensione e SHA-256;
3. lo estrae con `tar` di Debian (e `xz-utils`, nell'immagine) in
   `/opt/blender`, poi cancella l'archivio;
4. scrive `/usr/share/applications/blender.desktop` con l'icona: Blender è
   nel launcher.

«Rimuovi» cancella la cartella e il `.desktop`, e toglie solo i pacchetti
che l'installazione aveva portato: Mesa, che usa anche Wine, resta.

Blender disegna l'interfaccia e la vista 3D con OpenGL 4.3 di Mesa
(*llvmpipe*, sul processore, vedi «Grafica 3D» sotto) in una finestra
Wayland; EEVEE e Cycles (CPU) renderizzano. Nell'emulatore con KVM (4
processori, 4 GB) la finestra arriva circa un secondo dopo l'avvio, la
vista «Material Preview» del cubo in una ventina di secondi la prima volta
(Mesa compila gli shader), e il render EEVEE della scena di partenza in
circa 20 secondi. La memoria è quella che usa su Linux: circa 0,9 GB
all'avvio e 2,4 GB dopo un'anteprima e un render, per cui il Negozio dice
che servono almeno 4 GB.

Verificato con screenshot (1600x900, KVM): `install blender` scarica da
`download.blender.org`, controlla, estrae e installa in 74 secondi; dal
launcher (Ctrl+Spazio, «Blender», Invio) si apre la finestra con lo
splash; Material Preview e render EEVEE (F12). Non verificati: Cycles,
i file `.blend` aperti con un doppio clic, la rimozione dalla finestra del
Negozio.

### Pacchetti con un doppio clic

Nell'app File un doppio clic su un pacchetto lo installa in `sys:/apps`, in
sottofondo, con una notifica alla fine (`system/kernel/src/store.rs`,
`install_file`; i formati sono in `system/libs/justzip`):

| Pacchetto | Cosa succede |
|---|---|
| `.deb` (Debian, Ubuntu) | lo installa `dpkg`, in una finestra di justOS: vedi "Pacchetti Debian" qui sotto |
| `.tar.gz`, `.tgz`, `.tar.xz`, `.txz`, `.tar`, `.zip`, `.gz` | il primo programma Linux statico o Windows x64 dentro si installa |

Il decompressore xz è di justOS (`justzip::unxz`, `system/libs/justzip/src/xz.rs`):
legge il formato `.xz` con il filtro LZMA2 (quello che `xz` usa di serie) e
controlla CRC32 e CRC64; i filtri BCJ e delta non li legge. Provato con i
test di `make check` e, confrontandolo con `xz -dc`, con gli indici di
`trixie-security` e `trixie-updates` e con l'archivio di 735 MB delle app
Android (30 blocchi).

Dal Terminale fa lo stesso `install <file>`, per esempio
`install sys:/home/Scaricati/ripgrep-14.1.0-x86_64-unknown-linux-musl.tar.gz`.

### Pacchetti Debian

I `.deb` li installa `dpkg`, quello di Debian 13, che è nell'immagine con il
suo database (`/var/lib/dpkg`): `debroot.py` lo scrive quando fa l'albero,
con ogni pacchetto del sistema già installato, così `dpkg` sa cosa c'è.

Un doppio clic su un `.deb` apre la finestra «Installazione»
(`system/kernel/src/gui/apps/debinst.rs`). Prima di scrivere qualcosa legge
il pacchetto con `dpkg-deb -f` (gzip, xz o zstd: li apre `dpkg`), ne mostra
nome, versione, descrizione e spazio, e controlla che sia per amd64 (o
`all`), che le sue dipendenze ci siano, nelle versioni chieste (`>=`, `<<`,
`=`…), e che ci sia spazio. Se mancano dei pacchetti li prende
dall'archivio di Debian, come `apt install ./file.deb`: la finestra dice
«Servono anche 12 pacchetti, 34 MB da scaricare», con i nomi, e aspetta
«Installa». Con «Installa» scarica i pacchetti che servono (con una barra),
poi parte `dpkg -i` attraverso il livello Linux, script del pacchetto
compresi: prima le dipendenze, nell'ordine giusto, poi il file. Se qualcosa
va storto, i pacchetti nuovi si tolgono di nuovo. Alla fine, se il pacchetto porta un
`.desktop`, «Apri» avvia il programma, che è anche nel launcher; sennò la
finestra dice il comando da digitare nel Terminale.

Dal Terminale:

```
deb                        i pacchetti installati da un .deb (anche: deb list)
deb install hello.deb      installa, con gli stessi controlli della finestra; se
                           servono altri pacchetti li elenca e chiede
                           «Continuare? [s/N]» (con -y o --si non chiede)
deb get cowsay             installa un pacchetto dell'archivio, per nome
deb update                 scarica di nuovo l'indice dell'archivio
deb remove hello           lo toglie (dpkg --purge), con i pacchetti arrivati solo
                           per lui che non servono più a nessuno (come apt
                           autoremove); quelli del sistema restano
install hello.deb          come deb install
```

Nell'app File un `.deb` ha la sua icona (una scatola con la fascia «DEB»,
`application-x-deb.png` nel tema ticly-sequoia) e il tipo «Pacchetto
Debian»; la finestra d'installazione usa la stessa icona. Il giornale
intero dell'ultimo `dpkg` è in `/home/.cache/debinst/dpkg.log`.

**Come su Debian.** I pacchetti presi dall'archivio solo perché servivano
a un altro sono segnati in `/var/lib/apt/extended_states`
(`Auto-Installed: 1`, il file di apt, `justdeb::auto`); quello chiesto no.
`deb remove` toglie anche quelli segnati che nessun pacchetto rimasto
richiede (`Depends`, `Pre-Depends`, anche attraverso le alternative e i
`Provides`). `ca-certificates` resta sempre (anche a mano non si toglie):
toglierlo cancellerebbe `/etc/ssl/certs/ca-certificates.crt`, che justOS ha
di suo e che leggono tutti i programmi che usano TLS. Gli script dei pacchetti di terze parti trovano quello che
danno per scontato su Debian: `apt-config` (`rootfs/usr/bin/apt-config`,
che risponde a `shell` e `dump` con i valori di apt), le cartelle
`/etc/apt/sources.list.d`, `/etc/apt/keyrings`, `/var/lib/apt` e
`/usr/local/*`. Un archivio aggiunto da un pacchetto con la sua chiave
(`Signed-By:` nel formato deb822 o `[signed-by=…]` in una riga `deb`) si
controlla solo con quella chiave, come fa apt. `xdg-open` di justOS (che
passa file e indirizzi al desktop) è protetto da una diversione di dpkg
(`/var/lib/dpkg/diversions`): se un pacchetto porta `xdg-utils`, il suo
`xdg-open` va in `/usr/bin/xdg-open.debian`.

**Google Chrome** (`google-chrome-stable_current_amd64.deb`, 159) si
installa con 16 dipendenze dall'archivio; il suo script aggiunge
`/etc/apt/sources.list.d/google-chrome.sources` con la chiave di Google, e
`deb update` legge poi anche l'indice firmato di `dl.google.com`.
`deb remove google-chrome-stable` lo toglie con le sue dipendenze.
Lo script che lo avvia passa dei file con `<(…)` di bash: `/dev/fd/N` (e
`/proc/self/fd/N`) aprono il descrittore N. La sandbox di Chrome usa gli
spazi dei nomi utente; prima controlla di avere un thread solo contando i
collegamenti di `/proc/self/task` (`st_nlink` 3): le cartelle virtuali di
`/proc` hanno ora 2 collegamenti più uno per sottocartella, e
`/proc/self/task` elenca i thread del processo. `fstatat` relativo a una
cartella di `/proc` aperta (`self/task/` da `/proc`) trova i file virtuali,
`eventfd2` rifiuta i flag sconosciuti (Chrome lo prova con tutti i bit per
sapere se c'è) e `/etc/machine-id` ha un identificativo (fatto a caso la
prima volta e tenuto). Così la sandbox di Chrome (spazi dei nomi utente) e
il suo canale tra processi partono. La sua memoria condivisa: un memfd
riaperto da `/proc/self/fd/N` in sola lettura è un descrittore nuovo in sola
lettura (non una copia di quello scrivibile), e una mappa condivisa
scrivibile di un memfd aperto in sola lettura risponde `EACCES`, come su
Linux. Un thread finito non c'è più in `/proc/self/task/<tid>` (la sandbox
lo aspetta dopo averne fermato uno). Chrome si apre, dal launcher, con la
sandbox, e mostra i termini di servizio del primo avvio e, accettati, il
benvenuto, poi la sua finestra con le pagine («Accedi a Chrome»). Le pagine
partono perché una pagina resa di sola lettura da `mprotect` resta tale
anche dopo `fork` (il bit `READ_ONLY` delle tabelle delle pagine: prima la
copia alla prima scrittura la rendeva di nuovo scrivibile, e i processi
delle pagine di Chrome, che controllano che il kernel rifiuti di scriverci
con `EFAULT`, si fermavano).

#### Le dipendenze dall'archivio di Debian

Il codice è in `system/kernel/src/apt.rs` (scaricare, controllare, la
cache) e nella libreria `system/libs/justdeb` (con i test: `make check`):

- **Gli archivi** sono quelli di `/etc/apt/sources.list` (e
  `sources.list.d/*.list` o `*.sources`, il formato deb822): di serie
  `trixie`, `trixie-updates` e `trixie-security` di `deb.debian.org`,
  componente `main`, per amd64.
- **La firma.** Di ogni archivio si scarica `InRelease`, in HTTPS, e se ne
  controlla la firma OpenPGP con le chiavi di `debian-archive-keyring`
  (nell'immagine: `/usr/share/keyrings/debian-archive-keyring.pgp`) e di
  `/etc/apt/trusted.gpg.d`: RSA (PKCS#1 v1.5) ed Ed25519, con SHA-256, 384
  o 512 (`justdeb::pgp`, sopra `justtls`). Un indice senza una firma valida
  si rifiuta, e anche uno scaduto (`Valid-Until`). Cosa non si controlla:
  le chiavi si prendono come sono nel file, senza guardarne le
  autofirme, la scadenza o le revoche (il portachiavi è quello di Debian,
  nell'immagine, e lo si aggiorna con l'immagine).
- **L'indice.** `Packages.gz` (o `Packages.xz`, o `Packages` non
  compresso) si scarica per hash (`by-hash/SHA256`, se no per nome), se ne
  controllano dimensione e SHA-256 con quelli di `InRelease`, e se ne
  tengono solo i campi che servono, in `/var/cache/justos-apt`, per un
  giorno. Senza rete si usa la cache vecchia. Leggerlo, su `trixie` (quasi
  69.000 pacchetti, 13 MB compressi), prende qualche secondo
  nell'emulatore. `trixie-updates` e `trixie-security` hanno l'indice solo
  in `.xz` (il `Packages` non compresso è elencato in `InRelease` ma non
  c'è): justOS lo apre con il suo decompressore xz, quindi gli
  aggiornamenti di sicurezza ci sono. Un archivio che non si può leggere
  si salta (una riga nel giornale) ed è un errore solo se non se ne legge
  nessuno.
- **La scelta dei pacchetti** (`justdeb::resolve`): `Depends` e
  `Pre-Depends`, le alternative (`a | b`), le versioni (`>=`, `<<`, `=`…,
  con il confronto di dpkg: epoca, `~`, revisione), i pacchetti virtuali
  (`Provides`), Multi-Arch di base (`:any`, `all` e `amd64`). Si preferisce
  quello che c'è già, poi la versione più nuova; un pacchetto installato
  troppo vecchio si aggiorna. `Conflicts` e `Breaks`, in tutte e due le
  direzioni, fermano l'installazione con un messaggio (««a» non va
  d'accordo con «b», che è installato»). Non c'è il ritorno indietro di apt
  quando una scelta porta a un vicolo cieco: si sceglie una volta, in modo
  avido; per i pacchetti di Debian finora basta.
- **I file.** Ogni `.deb` si scarica in `/home/.cache/debinst/archives` e
  se ne controllano dimensione e SHA-256 con l'indice firmato; poi `dpkg -i`
  li installa a gruppi (un `Pre-Depends` chiude un gruppo, così il pacchetto
  richiesto c'è, configurato, prima di chi ne ha bisogno), in ordine di
  dipendenza, e per ultimo il file aperto.

`make test-compat` lo prova con un piccolo archivio fatto al momento
(`scripts/compat/aptarchive.py`, firmato con una chiave di prova messa
nell'immagine in `/etc/apt/trusted.gpg.d`), servito dal computer su cui gira
QEMU (10.0.2.2): un `.deb` con un `Pre-Depends`, una dipendenza con
versione e alternativa e un pacchetto virtuale si installa con le sue tre
dipendenze e il suo programma legge il file di una di esse; `deb get`
installa un pacchetto per nome; un conflitto, un file cambiato e un indice
firmato da una chiave sconosciuta si rifiutano.

I programmi dei pacchetti vanno in `/usr/bin` (o `/usr/games`, come
`cowsay`): la shell li trova per nome dopo i suoi comandi, i programmi di
`sys:/apps` e quelli di BusyBox. Uno script che comincia con `#!` (Perl,
Python, sh: `cowsay` è in Perl) parte con il suo interprete, come su Linux.
Le descrizioni dei terminali (`ncurses-base`, che Debian dà per scontato e
nessun pacchetto chiede) sono nell'immagine, così partono anche i programmi
con curses, come `sl`.
`hello` di Debian si chiama come l'app `hello` di justOS, quindi parte con
`sys:/usr/bin/hello`; la finestra, alla fine, dice già cosa digitare.

I programmi (ELF o `.exe`, riconosciuti dai primi byte anche senza
estensione) si avviano con un doppio clic come descritto qui sotto.

### Aprire con un doppio clic

Nell'app File un doppio clic sceglie cosa fare dal tipo del file
(`for_file` in `system/kernel/src/gui/apps/mod.rs`). Mentre un programma lento
parte, la sua icona salta nel dock finché non arriva la finestra.

| File | Cosa succede | Stato |
|---|---|---|
| `.exe` con finestre, con Wine (nell'immagine di disco di serie; non nel CD live né con `make WINE=0`) | parte con Wine, senza Terminale; la prima volta si apre la finestra «Programmi Windows» con la barra (circa 110 secondi nell'emulatore), poi il programma parte; altri programmi aperti nell'attesa vanno in coda | verificato con screenshot: barra 0-100%, nessuna finestra di Wine, poi il Blocco note a 64 bit; non verificati coda, annulla, tema chiaro, errore |
| `.msi`, con Wine | `msiexec /i` in un thread; il programma installato compare nel launcher con una notifica, e parte con un clic | verificato con un MSI di prova costruito con wixl (`Prova MSI`): installato, notifica, avvio con la finestra del Blocco note; nessun installer di terze parti provato |
| `.msp`, `.msix`, `.appx` | una notifica dice che non sono supportati | non verificato |
| `.exe` a 32 bit, `.bat`, con Wine | stessa strada (i `.bat` e i programmi da console girano nel Terminale) | non verificato con un doppio clic (a 32 bit funziona dalla shell) |
| `.exe` senza Wine (CD live, `make WINE=0`) | il piccolo `winrun`, come prima; `.msi` e `.bat` dicono che serve Wine | non verificato con un doppio clic |
| programma Linux con finestra (collegato a GTK, Qt, SDL, Wayland o X11) | parte senza Terminale | verificato |
| programma Linux da riga di comando | si apre nel Terminale | come prima |
| `.desktop` | parte il programma del suo `Exec` | verificato |
| AppImage | si estrae e parte da lì (`--appimage-extract-and-run`: FUSE non c'è); ci vuole un po' | verificato con una AppImage |
| `.deb` | la finestra «Installazione» lo legge, controlla dipendenze e spazio, prende dall'archivio di Debian i pacchetti che mancano e con «Installa» lo installa `dpkg` (vedi "Pacchetti Debian") | verificato con screenshot: `hello` di Debian 13 (barra, poi il comando da digitare), `xarchiver` (GTK 3: «Apri» apre la sua finestra, ed è nel launcher), `sl` (mancano `libncurses6` e `libtinfo6`: la finestra dice «Servono anche 2 pacchetti, 443 kB da scaricare», li scarica da `deb.debian.org` e li installa, e `sl` parte), `cowsay` (9 pacchetti, 9,7 MB, Perl compreso: il programma parte); `deb get -y figlet` dal Terminale; dal Terminale anche un `.deb` con membri zstd; non verificati il tema chiaro, «Aggiorna», un pacchetto con script che falliscono, lo spazio che manca |
| `.html`, `.htm` e link | si aprono in Firefox, se c'è; sennò i file nell'editor, e per i link una notifica dice che serve Firefox | verificato con un file .html; se Firefox è già aperto una seconda pagina non gli si può passare (manca D-Bus): una notifica dice di aprirla da Firefox (Ctrl+O) (verificato) |
| `.dmg`, `.pkg`, programmi Mach-O, cartelle `.app` di macOS | "Le app per macOS non funzionano su justOS." | non funziona |
| `.apk`, `.dex`, `.jar` | invariato (vedi sopra) | come prima |

Wine e Firefox vedono solo i file del volume di sistema (`sys:`).

### Cosa non può girare

- **macOS**: i programmi sono in formato Mach-O e usano le librerie di
  sistema di Apple (Cocoa, Metal…), che non si possono ridistribuire. Un
  doppio clic su un `.dmg`, un `.pkg` o una cartella `.app` lo dice con un
  messaggio.
- **Gran parte delle app Android del Play Store**: con ATL girano le app
  che usano le parti del framework che ATL ha già (vedi sopra); con
  `dalvik`, quelle che costruiscono l'interfaccia nel codice o con i layout
  XML e le risorse dell'APK. A `dalvik` mancano temi e stili, le immagini,
  le viste personalizzate con `Canvas`, i `Fragment`, la
  rete, i servizi di Google Play, il codice nativo (`.so`) e le lambda
  compilate con `invokedynamic` (quelle trasformate da `d8` vanno bene). I
  thread girano uno dopo l'altro.
- **Linux**: OpenGL e Vulkan ci sono; sulla GPU solo in una macchina
  virtuale con virtio-gpu 3D (venus e zink), altrimenti con il processore
  (Mesa, *llvmpipe* e *lavapipe*); niente buffer dma-buf, e non c'è un
  server X11: servono programmi che parlano Wayland.
- **Windows a 32 bit**: solo con Wine (nell'immagine di disco, non nel CD live); `winrun` esegue solo programmi a 64 bit.

## Provarlo

`make test-compat` compila al volo un piccolo programma Linux (con `musl-gcc`) e
alcuni Windows (con `x86_64-w64-mingw32-gcc`: console, file, tastiera e una
finestra), li mette su una copia dell'immagine insieme ai programmi del
negozio e ai programmi Java e Android di prova, avvia justOS e controlla che
funzionino. Se uno dei due compilatori non c'è, quella parte viene saltata (e
segnalata). I file `.dex` e `.apk` di prova sono già nel repository
(`system/libs/justdex/tests`); `build.sh` li ricrea con un JDK e `dx`.

Per compilare a mano un programma da provare:

```
musl-gcc -static -Os -o hello hello.c            # Linux
x86_64-w64-mingw32-gcc -O2 -o hello.exe hello.c  # Windows
```

poi copiarlo nell'immagine con `justtool fs` (vedi `docs/programmi.md`).

`make test-audio` fa suonare anche `paplay`, insieme a un tono della shell,
e controlla nella registrazione di QEMU che i due suoni ci siano, mescolati,
e che il flusso duri quanto il suo file; un secondo caso lo ripete senza
scheda audio. Due casi registrano con `parec`: `linux-rec` su una scheda
con ingresso (`hda-duplex`), in cui QEMU fa entrare un tono a 1000 Hz da
un file (il driver audio «disk» di SDL), e `linux-rec-nocard` senza
scheda. `parec` deve essere prima rifiutato (permesso negato con `perms`)
e poi, consentito, registrare il tono (o il silenzio) alla frequenza
chiesta, misurata fra una registrazione di 3 s e una di 8 s; il monitor
deve avere il tono della shell. Con la scheda la frequenza misurata sta
qualche punto percentuale sopra (QEMU tiene il suo tempo per i dispositivi
audio), senza scheda è quella dell'orologio.

Wine non è nell'immagine dei test, quindi il suo suono si prova a mano con
`make test-wine-audio` (circa 6 minuti, quasi tutti per preparare `C:`):
un programma Windows (`scripts/compat/sndtest.c`) suona 2 s a 660 Hz con
WASAPI (float a 32 bit, il formato di Wine), 2 s a 880 Hz con `waveOut`
(16 bit) e registra 3 s con la cattura di WASAPI dal microfono, in cui
QEMU fa entrare il tono a 1000 Hz; lo script controlla i due toni in
quello che la scheda ha suonato, l'orologio di WASAPI e il tono nella
registrazione.
