# L'interfaccia grafica

Quando il loader trova uno schermo grafico di almeno 800x600, justOS si avvia
in modalità grafica. Sullo schermo non compare mai testo tecnico: il kernel
scrive i suoi messaggi solo sulla porta seriale e nel giornale di sistema, e
le righe di comando si vedono soltanto aprendo il Terminale. Anche un errore
fatale mostra una schermata semplice («justOS si è dovuto fermare»), con i
dettagli solo sulla porta seriale.

## Avvio

1. **Splash**: logo, nome e una barra che avanza mentre il kernel avvia le sue
   parti (memoria, dischi, driver, rete) e carica icone e sfondi.
2. **Primo avvio**: una configurazione guidata in nove passi, con una barra
   di puntini che mostra a che punto sei e uno scorrimento di 200 ms tra un
   passo e l'altro:
   1. *Benvenuto* (pulsante **INIZIA**; la lingua per ora è solo l'italiano);
   2. *Tastiera*: Italiano o English (US), con un campo per provarla;
   3. *Rete*: per ogni scheda trovata mostra "Connesso" con l'indirizzo DHCP,
      "Cerco la rete…" oppure "Nessuna risposta" con il pulsante **Riprova**
      (rifà il DHCP); una riga dice se *Internet funziona* o c'è la *Rete
      locale soltanto* (risolve `raw.githubusercontent.com`, da cui arriva
      l'indice degli aggiornamenti, e si connette alla porta 443). Senza
      schede: "Nessuna scheda di rete". Il Wi-Fi non c'è ancora e la pagina lo
      dice solo se non c'è un cavo collegato. Si può sempre continuare senza
      rete. L'indirizzo fisso non è supportato dallo stack di rete e non è
      offerto;
   4. *Il tuo account*: nome e password facoltativa con conferma (la stessa
      password del blocco schermo, salvata con salt e hash);
   5. *Nome del dispositivo*: proposto dal nome ("Anna-PC"), validato come
      nome host (lettere senza accenti, cifre, trattini, 1-63 caratteri); è il
      nome che vede la rete (opzione 12 del DHCP), i programmi Linux
      (`uname -n`, `/etc/hostname`, `/proc/sys/kernel/hostname`), *Informazioni
      su justOS* e la shell (`hostname`, `sysinfo`);
   6. *Data e ora*: l'ora del computer con frecce per correggerla (scrive
      l'orologio CMOS). justOS non ha ancora i fusi orari: l'orologio è l'ora
      locale;
   7. *Privacy e aggiornamenti*: aggiornamenti automatici delle app, suono
      all'avvio, widget sulla scrivania;
   8. *Sfondo*;
   9. *Tutto pronto*: riepilogo e **Inizia**.

   Si usa con il mouse o con la tastiera (Invio per andare avanti, Esc per
   tornare indietro, Tab o frecce tra i campi). Con le impostazioni di
   partenza basta Invio a ogni passo, scrivendo il nome al passo *Il tuo
   account*. Niente viene salvato prima dell'ultimo passo: se si spegne prima,
   la configurazione riparte da capo. Alla fine crea le cartelle della home
   (Documenti, Scaricati, Immagini, Musica, Video, Scrivania, Progetti).
   Per l'automazione, nella shell `setup skip` la segna come fatta (`setup`
   mostra lo stato).
3. **Avvii successivi**: dopo lo splash compare direttamente la scrivania.

Le scelte sono in `sys:/system/settings` (il nome del dispositivo come
`device-name=`, modificabile in *Impostazioni → Generale → Nome del
dispositivo*); *Impostazioni → Generale → Configurazione iniziale* la ripropone al prossimo avvio. Il CD live non
conserva nulla, quindi mostra la configurazione ogni volta.

## La scrivania

Presa a modello da macOS:

- **Niente barra in alto**: l'ora e la data fluttuano al centro, con le
  cifre in pixel morbidi (bianche o nere secondo lo sfondo, con una
  piccola ombra). Un clic sull'ora o sulla data blocca lo schermo.
- **La barra dinamica**: un'unica superficie di vetro scuro in basso al
  centro dello schermo principale, che prende il posto del dock, dell'isola,
  del centro di controllo, di Applicazioni, della schermata di blocco e dei
  banner delle notifiche (vedi [La barra dinamica](#la-barra-dinamica)). A
  riposo è il dock: a sinistra il logo di justOS (le quattro forme) su un bottone
  scuro e tondo (un clic apre il launchpad, il tasto destro il menu di sistema:
  *Info su justOS*, *Impostazioni di sistema*, *Negozio*, *Monitor
  attività*, *Desktop e finestre*, *Schermata*, *Blocca schermo*,
  *Sospendi* quando il computer può, *Riavvia*, *Spegni*), poi le app tenute
  nella barra (File, Editor di testo, Note, Calendario, Foto, Musica,
  Calcolatrice, Negozio, Impostazioni), quelle aperte che non ci sono già e
  il Cestino; con una canzone in corso, la sua copertina e un equalizzatore;
  a destra lo stato (rete, volume e, sui portatili, un anello intorno con la
  carica della batteria). Un puntino sotto un'icona segna le app aperte;
  quella di un'app che parte **rimbalza**. Il tasto destro su un'icona apre
  il suo menu (*Apri* o *Mostra*, *Nuova finestra*, le sue finestre,
  *Rimuovi dal dock* / *Mantieni nel dock*, *Chiudi*; per il Cestino *Apri*
  e *Svuota cestino*). Le app tenute stanno nelle impostazioni (`dock`).
- **Centro di controllo** (clic sullo stato): sopra la barra una pillola con
  il nome dell'account, un gruppo di due pulsanti, *Controlli* e
  *Notifiche* (con il numero delle notifiche non ancora viste), e un
  pulsante con l'ingranaggio delle Impostazioni;
  nella barra i riquadri *Wi-Fi* e *Bluetooth* (viola quando sono collegati;
  la freccia apre la loro pagina con le reti o i dispositivi, l'interruttore
  e *Impostazioni Wi-Fi…*), *Non disturbare*, due cursori verticali per
  volume e luminosità (si trascinano o si gira la rotella), la canzone di
  Musica con riproduci e avanti, *Blocca*, *Riavvia*, *Spegni* e la batteria
  (o *Corrente* senza batteria). Esc o un clic fuori tornano indietro di un
  passo.
- **Centro notifiche**: la pagina *Notifiche* del centro di controllo, della
  stessa misura, così le due pagine si scambiano sul posto. A sinistra il
  mese (un clic apre Calendario), a destra le notifiche ricevute, la più
  recente in alto, tre alla volta (la rotella scorre le altre), ognuna con
  la sua X; sotto, quante sono e *Cancella tutto*.
- **Widget**: sulla scrivania ci sono solo widget (le app stanno nel
  launchpad). Sono nove: *Saluto* (con la data e il nome), *Calendario*
  (oggi e il prossimo evento, o tutto il mese), *Eventi* (i prossimi del
  Calendario), *Promemoria* (le cose da fare), *Note* (l'ultima nota),
  *Musica* (il brano, play/pausa e avanti), *Sistema* (memoria, rete, da
  quanto è acceso), *Batteria* e *Spazio* (lo spazio libero dei dischi).
  Sono di vetro scuro come la barra e stanno su una griglia di celle
  quadrate da 148 punti, in tre misure: piccolo (una cella), medio (due
  affiancate), grande (due per due); ogni widget ha le sue. La griglia
  occupa tutta la scrivania tranne il posto dell'orologio, l'angolo dei
  chip (in alto a destra) e la fascia del dock. Un clic su un widget apre
  la sua app. Il tasto destro → *Modifica i widget…* li sistema: l'orologio
  lascia il posto a *Aggiungi widget* e *Fine*, le celle libere si vedono
  appena, ogni widget ha un «−» in alto a sinistra per toglierlo e, se ha
  più misure, un arco nell'angolo in basso a destra che si trascina per
  ingrandirlo o rimpicciolirlo. Un widget si trascina dove si vuole e,
  lasciato, scivola alla cella libera più vicina. *Aggiungi widget* apre la
  galleria con quelli che mancano; un clic lo mette nel primo posto libero.
  Esc, *Fine* o un clic sulla scrivania vuota finiscono. Tutto si muove
  sulla molla della barra: un widget nuovo arriva da 0,8 della sua misura
  mettendosi a fuoco, uno tolto si sfoca e sparisce, uno spostato scivola
  al suo posto andando appena oltre. La disposizione resta nelle
  impostazioni (`desk`, come `greeting:m:0:0,calendar:l:0:1`); su uno
  schermo più piccolo quello che non ci sta va nel posto libero più vicino,
  rimpicciolito se serve. *Mostra/Nascondi i widget* li toglie tutti senza
  dimenticarli (`widgets`).
- **Cartelle sulla scrivania**: una cartella del launchpad diventa un
  widget con le sue app, in tre misure: piccola (quattro icone due per
  due), media (quattro in fila con il nome sotto, come la scheda del
  launchpad) e grande (fino a dodici, in tre file). Se le app sono più di
  quelle che ci stanno, l'ultimo posto tiene quattro icone piccole, *Altre
  n*. Ci si arriva in tre modi: si trascina fuori la scheda della cartella
  (il launchpad se ne va, la scheda diventa il widget sotto il puntatore e,
  lasciata, va alla cella libera più vicina), tasto destro sulla scheda →
  *Aggiungi alla scrivania*, oppure il pulsante *Aggiungi alla scrivania*
  della cartella aperta (che poi dice *Sulla scrivania*: un clic la toglie).
  Un clic su un'app del widget la apre; altrove, la cartella si apre nel
  launchpad crescendo dal widget. Si sposta, si ridimensiona e si toglie
  come gli altri widget; nelle impostazioni è `folder=<nome>`
  (`folder=Giochi:m:2:0`). Le sue app si aggiornano ogni minuto, così una
  app installata compare da sola.
- **Chip**: quello che va e viene compare in alto a destra come una
  pillola: una chiavetta USB collegata (un clic la apre in File, il
  pulsante la espelle dopo averci scritto tutto), la batteria sotto il
  15 %, gli aggiornamenti pronti, il disco di sistema quasi pieno, un
  dispositivo Bluetooth connesso. Arrivano come le notifiche (una bolla che
  cade e si allarga in pillola, il testo si mette a fuoco) e se ne vanno
  quando la cosa finisce; la X ne chiude uno finché non torna. Se ne
  vedono tre, il più nuovo in alto. Con un'app a tutto schermo, dove
  l'orologio non c'è, il chip nuovo compare per quattro secondi in alto al
  centro, al posto dell'orologio, poi rientra. `desk usb <nome>` nella
  shell seriale ne fa comparire uno finto, per le prove.
- **Launchpad** (il logo o Ctrl+Spazio): la barra diventa un campo di
  ricerca e sopra compaiono le **cartelle**, come la Libreria app
  dell'iPhone ma rettangolari: una scheda di vetro larga per ogni tipo di
  app (*Suggerite*, cioè le ultime aperte da qui, poi *Sistema*,
  *Produttività*, *Multimedia*, *Creatività*, *Internet*, *Ufficio*, *Just
  Apps*, *Giochi*, *Strumenti*, *Sviluppatori*, *Windows*...), con il nome
  sotto. Una scheda tiene quattro icone grandi in fila; se le app sono di
  più, al quarto posto ci sono quattro icone piccole. Un clic su un'icona
  grande apre l'app, un clic sul resto della scheda apre la cartella: la
  scheda cresce in un pannello con tutte le sue app (la rotella scorre le
  righe in più); un clic fuori o Esc la chiude. Le app del Negozio vanno
  nella cartella della loro categoria, i programmi Linux in quella delle
  loro *Categories*, quelli Windows in *Windows*. Non esiste una cartella
  di una sola app: queste app finiscono insieme in *Altre*, e se ne resta
  una sola è mostrata da sola, senza scheda, con il suo nome, dove starebbe
  la prima icona di una scheda (in colonna con le icone sopra). Le schede vanno a pagine
  (pallini, frecce, rotella). Appena si scrive, al posto delle cartelle
  compare la griglia delle app trovate; Invio apre la prima, Esc chiude. La ricerca è anche quella di **Spotlight**: sopra le app
  compaiono i **calcoli** (`12*3+4` → `= 40`, Invio lo copia), le
  **impostazioni** per parola («sfondo», «volume», «password», «processore»...)
  e i **file e le cartelle** della home per nome, che si aprono con l'app
  giusta. La home viene letta una volta sola all'apertura della ricerca.
  Da tre lettere in su si cerca anche **nel contenuto** dei file di testo
  (`txt`, `md`, `rs`, `c`, `h`, `py`, `json`, `csv`, `html`, `xml`,
  `conf`, `sh`, `log`...): i risultati arrivano sotto quelli per nome, nella
  sezione *Contenuto*, con la riga trovata e le parole cercate più chiare.
  La ricerca va avanti qualche millisecondo per fotogramma, così scrivere
  non aspetta mai: al più 200 file per ricerca, fino a 256 KiB l'uno, i più
  vicini alla home per primi, 3 risultati; i testi letti restano in memoria
  (fino a 4 MiB) finché la ricerca è aperta, così la lettera seguente non
  rilegge il disco. Maiuscole e minuscole, anche accentate, sono uguali.
- **Notifiche**: un'app installata, un timer scaduto, un file salvato, un
  programma che si è chiuso per un errore. Una mini pillola (l'icona
  dell'app e il titolo) esce dalla barra come una goccia d'acqua, legata
  al dock da un collo che si assottiglia finché si stacca: sale e si
  allarga nello stesso momento, su una sola molla (appena oltre la sua
  misura, una volta), e quello che dice si mette a fuoco quando ha quasi
  la sua forma. Quando la goccia si stacca (o ci ricade) il bordo del dock
  cede un poco, come l'acqua. Resta sopra la barra per 4,6 secondi, poi
  rientra senza rimbalzi: il testo va via per primo, sfocandosi, e la
  goccia si stringe e affonda nel dock; la barra resta il dock e si può
  usare. Un clic sulla pillola la fa rientrare allo stesso modo mentre,
  nello stesso momento, il dock le cresce incontro e
  diventa la notifica intera (icona, app, titolo, testo e una linea che si
  consuma), poi torna il dock; un altro clic la chiude subito. Se la barra
  apre altro (lanciatore, centro di controllo) la pillola rientra. Con *Non disturbare*
  acceso la barra mostra solo *Notifica silenziata*. Restano nel centro
  notifiche (pagina *Notifiche* del centro di controllo).
- **Musica**: mentre c'è un brano la barra si sdoppia, un passo alla
  volta. Prima il dock fa posto: si sposta a sinistra e, se i due non
  starebbero sullo schermo, tutta la barra rimpicciolisce un poco (il dock
  tiene tutte le sue icone). Poi dal suo lato destro si stacca una goccia
  (con il collo che la tiene al dock finché si spezza) che scivola fuori e
  intanto si allarga in una capsula di vetro con la
  copertina, l'equalizzatore e play/pausa. Un clic sulla capsula apre il
  lettore, il pulsante mette in pausa o riprende. Quando la musica finisce
  la capsula si svuota, si stringe e il dock la riassorbe; mentre lei
  affonda il dock torna al centro e alla sua misura.
- **Tasto destro** sulla scrivania: cambiare sfondo, modificare, mostrare
  o nascondere i widget, impostazioni dello schermo, informazioni.
- **Finestre**: una cornice di vetro scuro (lo sfondo sfocato sotto una
  tinta scura, una linea bianca sottile tutt'intorno e un riflesso lungo il
  bordo superiore) con il nome dell'app in alto a sinistra e, in alto a
  destra, in una pillola con un contorno sottile (come nella decorazione
  delle finestre di ArcBase), tre pulsanti tondi scuri con i simboli di
  Lucide: riduci, schermo intero e chiudi, sempre arancione (più scuro sotto
  il puntatore); il contenuto
  sta su un pannello arrotondato più scuro, con la barra laterale a parte
  nelle app che ne hanno una (gli angoli dove i due pannelli si toccano sono
  più stretti). La linea è una sola, quella della cornice: i pannelli non
  ne hanno. Le finestre dei programmi hanno gli stessi pannelli: un
  programma chiede la barra laterale con `WIN_SIDEBAR` (justScript lo fa
  per uno `split` di barra e contenuto). Si spostano trascinando la riga del titolo; il
  **doppio clic** la ingrandisce fino alla barra, che resta visibile (un
  altro doppio clic la riporta com'era). Si ridimensionano da tutti e
  quattro i lati e gli angoli (otto maniglie), fino a 460 × 320 al minimo.
  Ridotta, la finestra si piega a **genio** dentro la sua icona nella barra
  (450 ms) e ne riesce allo stesso modo. A **schermo intero** (il pulsante
  centrale o **F11**) la finestra prende tutto lo schermo e la barra si
  nasconde: torna portando il puntatore sul bordo in basso o premendo da
  solo il tasto logo; Esc o F11 escono. **Alt+Tab** passa alla finestra
  successiva; le altre scorciatoie delle finestre usano il tasto Just (vedi
  [Le scorciatoie con il tasto Just](#le-scorciatoie-con-il-tasto-just)).
- **Dialoghi**, come in macOS e Windows: un dialogo che dice a quale
  finestra appartiene (un selettore di file o una domanda di un programma
  Linux, vedi [compat.md](compat.md)) si apre al centro di quella finestra
  e le resta sempre sopra. Portare davanti la finestra (clic, dock,
  Alt+Tab, vista d'insieme) porta davanti anche i suoi dialoghi, e il
  fuoco resta al dialogo; ridurla li riduce, riaprirla li riporta; spostarla
  su un altro desktop li porta con lei. Nella vista d'insieme un dialogo sta
  sopra il riquadro della sua finestra, e il menu del dock non lo elenca.
- **Snap**, come in Windows: una finestra trascinata sul bordo sinistro o
  destro occupa quella metà dello schermo, in un angolo un quarto, sul bordo
  in alto tutto lo schermo; mentre si trascina un riquadro chiaro mostra
  dove andrà.
  Da tastiera (finestre ridimensionabili) **Ctrl+Alt+←/→** per le metà,
  **Ctrl+Alt+U/I/J/K** per i quarti, **Ctrl+Alt+↑** ingrandisce e
  **Ctrl+Alt+↓** ripristina. Trascinata via, la finestra torna alla sua
  misura di prima.
- **Desktop virtuali e vista d'insieme**: **F3** (o **logo+Tab**, o
  *Desktop e finestre* nel menu del logo) mostra in alto i desktop e sotto
  le finestre di quello attuale affiancate; un clic su una finestra la porta
  davanti, trascinata su un desktop ci si sposta, trascinata sul **+** ne
  crea uno nuovo (fino a sei); la × su un desktop lo toglie e le sue
  finestre passano a quello prima. **Ctrl+Alt+PagSu/PagGiù** (o
  **logo+Ctrl+←/→**) passano al desktop accanto, **Ctrl+Alt+Maiusc+←/→**
  ci portano la finestra in primo piano (oltre l'ultimo ne crea uno). Con
  più desktop, dei pallini sotto l'ora dicono dove si è; il dock e Alt+Tab
  portano al desktop della finestra scelta.
- **Trascinare i file**: da File si trascinano uno o più file (Ctrl+clic e
  Maiusc+clic selezionano, Ctrl+A tutto) su una cartella, su una risorsa a
  sinistra, su una scheda o su un'altra finestra di File. Sullo stesso
  volume si spostano, tra volumi diversi si copiano; tenendo **Ctrl** (o
  Alt) si copia sempre e compare un **+** verde, con **Maiusc** si sposta
  sempre. Rilasciati sul Cestino del dock ci finiscono dentro; sull'icona di
  un'app (Editor, Foto, Musica, File) si aprono lì; sul
  Terminale ne scrivono il percorso; nell'Editor si aprono. Le app del
  Negozio che lo chiedono (Disegno) ricevono i file, solo in lettura.
- **Schermata**: il tasto **Stamp** (o *Schermata* nel menu del logo) salva
  lo schermo in `sys:/home/Immagini` come `Schermata <data> alle <ora>.qoi`,
  che Foto apre subito.
- **Blocco**: **Ctrl+Maiusc+L**, *Blocca schermo* nel menu del logo o *Blocca* nel
  centro di controllo nascondono le finestre: restano lo sfondo sfocato,
  l'ora grande con la data e la barra, che diventa il blocco con l'iniziale e
  il nome dell'account. Se la password è un **PIN** di 4-8 cifre compare un
  tastierino (anche con i tasti numerici; all'ultima cifra controlla da
  solo); altrimenti un campo per la password e Invio. Un errore scuote i
  pallini in rosso. Con una password (*Impostazioni → Blocco e password*)
  justOS si avvia bloccato, si blocca da solo dopo 2, 5 o 15 minuti senza
  usarlo e prima di ogni sospensione; senza password basta Invio. La
  password non è salvata in chiaro: nelle impostazioni c'è un sale casuale e
  20 000 passaggi di SHA-256 (`settings::check_password`).
- **Aggiornamenti**: con la rete, all'avvio e una volta al giorno justOS
  legge l'indice firmato degli aggiornamenti. Una versione nuova si
  scarica e si scrive nell'altro slot di sistema; con gli aggiornamenti
  automatici succede da sola, poi una notifica chiede di riavviare. In
  *Info sistema* il pulsante passa da *Cerca aggiornamenti* a *Installa*,
  *Scarico…*, *Installo…* e *Riavvia*. Accanto ci sono *Annulla* e *Torna a
  <versione precedente>*. Se la versione nuova non parte, justOS torna da
  solo alla precedente e lo dice. Una release su GitHub che l'indice non ha
  ancora è solo annunciata.

### Lo stile: just UI

L'aspetto di justOS è **just UI** (github.com/justapps-it/justUi): vetro
scuro, testo bianco, il bianco come colore di risalto (con il nero sopra),
pillole e il «gioco degli angoli». Il carattere è Allo (di Josh Puckett, lo stesso di just UI), i
simboli sono quelli di [Lucide](https://lucide.dev) (l'atlante
`sys:/system/gui/symbols.bin`, fatto da `tools/assets/gen_symbols.py`). I
componenti stanno nella libreria `justkit` (`system/libs/justkit`), la
stessa che disegna le finestre dei programmi justScript; il kernel la usa
con i suoi caratteri e i suoi simboli tramite `ui::kit()`, i programmi
tramite `justui::ui`.

- **Vetro** (`ui::glass`, la cornice delle finestre, la barra dinamica, i
  menu): lo sfondo sfocato sotto una tinta scura, una linea bianca sottile
  tutt'intorno e un riflesso lungo il bordo superiore, con un'ombra morbida.
  Il contenuto di una finestra sta su un pannello nero al 35 %.
- **Finestra divisa** (la SplitWindow di just UI): le finestre con una
  barra laterale (File, Impostazioni, Negozio, Note, i programmi justScript
  che la chiedono) sono due pannelli di vetro staccati da un piccolo
  spazio, la barra laterale con il titolo e il contenuto con i pulsanti.
  Angoli grandi verso l'esterno (26) e piccoli dove si guardano (10): con
  il gioco degli angoli sembrano ancora una finestra sola.
- **Righe e schede**: bianco al 3,5 % con una linea bianca all'8 %
  (`Kit::row_box`, `Kit::modular` per le schede che si sollevano sotto il
  puntatore). Le righe di un elenco si toccano quasi (4 unità) e si
  dividono gli angoli: 24 alle estremità, 6 dove due righe si incontrano
  (`justkit::corners`).
- **Il gioco degli angoli** (`justkit::group_corners`): nei gruppi di
  pulsanti (la barra laterale di File, Impostazioni e Negozio, i controlli
  segmentati) l'elemento scelto diventa una pillola bianca e gli angoli dei
  vicini si piegano verso di lui.
- **Controlli**: il pulsante principale è una pillola bianca con il testo
  nero, gli altri bianchi trasparenti con una linea sottile, quello
  pericoloso rosso tenue (`ui::button`, `button_danger`); l'interruttore ha
  la pista grigia con il pomello bianco quadrato e, acceso, la pista bianca
  con il pomello tondo scuro (`ui::toggle`); i cursori sono una barra
  bianca su una pista al 10 % (`ui::slider`); i campi sono neri trasparenti
  con il bordo che si schiarisce quando si scrive (`ui::text_field`,
  `search_field`). Poi i Tag, le StatusPill verdi, gli stati vuoti
  tratteggiati, gli avvisi.
- **Simboli a pixel morbidi**: le cifre dell'orologio e qualche disegno
  della scrivania sono ancora pixel morbidi (`ui::soft_pixels_at`,
  `Canvas::soft_grid`): ogni simbolo è poche righe di testo (`#` è una
  cella piena, `.` vuota), con gli angoli in fuori arrotondati di mezza
  cella e quelli in dentro raccordati.

### I colori

Le tavolozze sono due, `ui::DARK` e `ui::LIGHT`. Il tema si sceglie in
Impostazioni → Aspetto (*Scuro* o *Chiaro*, `theme=light` in
`settings.txt`) e vale solo per le finestre delle app di sistema e i loro
menu: la barra, il dock, i widget e la schermata di blocco restano scuri.
In `justkit::color` ci sono la scelta (`set_light`) e un interruttore,
`themed`, che `Window::draw` e il disegno dei menu accendono mentre
disegnano; `light()` è vero solo con tutti e due. I colori «bianchi a una
certa opacità» si scrivono `color::fg(pct)` (`ui::fg(a)`): nel chiaro
diventano neri a tre quarti dell'opacità. *Automatico* (`theme=auto`) è
chiaro dalle 7 alle 19 e scuro il resto del giorno: la scrivania lo
controlla ogni minuto (`settings::turn_theme`).

Anche i programmi seguono il tema: la chiamata `THEME` risponde con quello
scelto, e `justui` la ripete a ogni evento, usa la sua tavolozza chiara
(`ui::LIGHT`) e accende il tema di `justkit` per tutta la finestra. Le app
justScript lo controllano ogni due secondi e si ridisegnano quando cambia
(`arc_vm::theme::set_light`: le parole dei colori, `text`, `muted`,
`content`..., diventano quelle chiare). Ai programmi GTK il kernel dà il
tema `justOS` (vedi [compat.md](compat.md)), che resta scuro.

I colori si leggono con le funzioni di `ui`: `ui::text()`, `text_dim()`,
`text_faint()`, `well()`, `pane()`, `line()`, `sheen()`, `sel()`,
`hover()`, `cell()`, `panel_top()`, `panel_bottom()`, `knob_grad()`,
`knob_glyph()`, e l'accento con `ui::accent()` (bianco nello scuro, nero
nel chiaro) e `ui::ink()` (il colore da scriverci sopra). Sono fissi `RED`, `GREEN` e `WARNING` di stato e i colori dei
pulsanti pericolosi (`DANGER_FILL`, `DANGER_BORDER`, `DANGER_TEXT`). Su un
fondo bianco (il pulsante principale, la pillola scelta, un badge) il testo
va in `ui::ink()`.

### Pannelli galleggianti

La tastiera su schermo e il pannello delle emoji sono **pannelli**, non
finestre da sistemare: hanno solo il pulsante di chiusura (niente riduci né
schermo intero, nemmeno da tastiera) e niente menu *Finestra*.

### Schermi touch

Un dito (o una penna) sullo schermo muove il puntatore e preme il tasto
sinistro; un **tocco lungo** è il tasto destro. Toccare un campo di testo
apre la **tastiera su schermo**, come su un tablet Windows, senza togliere il
fuoco al campo. Valgono gli schermi touch HID (USB e I²C) e quello di QEMU
(`-device virtio-multitouch-pci`, driver `virtioinput`).

### I menu delle finestre

Nella riga del titolo, dopo il nome dell'app (nelle finestre divise
all'inizio del pannello principale), ci sono i menu dell'app, come nella
barra dei menu del Mac, e per ultimo *Finestra* (Riduci nel dock, Schermo
intero, Scorciatoie da tastiera, Chiudi la finestra, Chiudi l'app), che il
gestore delle finestre aggiunge a tutte. Un'app li
dà con `App::menus()`: ogni voce ha un nome, un'icona e, se ce l'ha, la
scorciatoia (`wm::ctrl('n')`, `wm::key(...)`), che si vede a destra nel
menu. Scegliere una voce con una scorciatoia manda quel tasto all'app, come
se fosse stato premuto; le altre chiamano `App::command(menu, voce)`. Un
clic sul titolo apre il menu (un altro clic lo chiude), con un menu aperto
basta passare sugli altri titoli; F10 apre il primo, ↑↓ scelgono la voce,
←→ passano al menu accanto, Invio la sceglie ed Esc chiude. Le scorciatoie
si scrivono a parole («Ctrl+Maiusc+Z», «Su», «Sinistra»): i caratteri non
hanno le frecce.

Anche i programmi hanno i loro menu, con la chiamata `WIN_MENU` (vedi
[programmi](programmi.md)): un testo con `# Titolo` per ogni menu, `-` per
una riga e una voce per riga (nome, poi la scorciatoia e il simbolo dopo un
tab). Una voce con la scorciatoia manda quei tasti al programma, una senza
l'evento `WIN_EV_MENU`. Campo minato ha *Partita* e *Livello*; le app
justScript hanno *Vai*, con le voci e i pulsanti della loro barra laterale
(sceglierne una è come cliccarla).

### Le scorciatoie con il tasto Just

Il tasto Just (il tasto Windows sulle tastiere dei PC) tiene le scorciatoie
del sistema, così Ctrl resta alle app:

| Tasti | |
|---|---|
| Just+W | chiude la finestra |
| Just+Q | chiude l'app, cioè tutte le sue finestre |
| Just+M | riduce la finestra nel dock |
| Just+F | schermo intero, e indietro |
| Just+Sinistra, Just+Destra | affianca la finestra a metà schermo |
| Just+Su, Just+Giù | ingrandisce la finestra, la rimette com'era |
| Just+Spazio | cerca e apre (il launchpad, come Ctrl+Spazio) |
| Just+Tab | i desktop e le finestre |
| Just+E | File |
| Just+, | Impostazioni |
| Just+K | il pannello delle scorciatoie |
| Just+D | mostra la scrivania (riduce tutte le finestre), e le rimette com'erano |
| Just+L | blocca lo schermo |
| Just+. (o Just+;) | emoji e simboli |
| Just+V | la cronologia degli appunti |
| Just+Maiusc+S | lo Strumento di cattura |
| Just++, Just+-, Just+Esc | la lente d'ingrandimento: più grande, più piccola, spenta |
| Alt+F4 | chiude la finestra (come Just+W) |
| Ctrl+Maiusc+Esc | Gestione attività |

Le ultime righe sono quelle di Windows, con lo stesso significato: chi
arriva da lì le trova dove se le aspetta. Al primo avvio una notifica
ricorda la guida *Da Windows a justOS*, che mette in fila le cose di
Windows e dove stanno in justOS; la ricerca trova le app anche con i nomi
di Windows (snipping, mspaint, diskmgmt, osk, webcam, task manager).

Il tasto Just **tenuto premuto da solo** per quasi un secondo mostra il
pannello delle scorciatoie dell'app in primo piano: le voci dei suoi menu
che ne hanno una, divise per menu, poi quelle della finestra e del sistema.
Si chiude lasciando il tasto (Just+K lo lascia aperto fino a Esc o a un
clic). Premuto e lasciato da solo, senza aspettare, il tasto fa salire la
barra sopra una finestra a schermo intero, come prima. Il driver della
tastiera dice alla scrivania quali tasti sono arrivati con Just premuto
(`input::gui_key`), e quegli eventi (`Event::Shortcut`) non vanno alle app.
Il codice è in `system/kernel/src/gui/desktop/keys.rs`.

### Le Impostazioni

A sinistra una barra con la ricerca e tredici sezioni, un gruppo di pulsanti
just UI con il simbolo di Lucide di ognuna (la sezione aperta è la pillola
bianca): *Generale*, *Rete e Wi-Fi*, *Aspetto* (lo sfondo), *Schermo*,
*Suono*, *Bluetooth*, *Tastiera*, *Data e ora*, *Blocco e password*,
*Privacy*, *Accessibilità*, *App predefinite* (l'app che apre le immagini,
Anteprima o Paint, e le pagine web, Firefox se c'è o l'Editor di testo) e
*Aggiornamenti* (cerca, scarica e installa justOS nell'altra copia, poi
«Riavvia ora»; sotto le due copie e le app del Negozio da aggiornare). A destra le **schede** (`Card`) della sezione, ognuna un elenco
di **righe** (`Row`) unite dagli angoli: un'etichetta, una riga di
spiegazione facoltativa e un controllo (`Ctl`) a destra, oppure sotto per
quelli larghi (sfondi, risoluzioni). Una riga che apre qualcosa (un
permesso, un risultato della ricerca) ha la freccia di just UI in fondo.
Le frecce su e giù cambiano sezione, Pag su e Pag giù scorrono.

La sezione *Privacy* ha una scheda con i permessi (fotocamera, microfono,
cartelle…): un clic apre l'elenco delle app che lo hanno chiesto, ognuna
con un interruttore. Sotto c'è una scheda per app, con un interruttore per
permesso e «Chiedi di nuovo», che dimentica le sue risposte. Le app del
Negozio installate compaiono con i permessi del manifest anche prima di
averli chiesti. La finestra della domanda è in `gui/apps/prompt.rs`.

La sezione *Accessibilità* ha il **contrasto elevato** (finestre opache,
testo bianco o nero pieno, bordi più netti, nel tema chiaro e in quello
scuro), la dimensione dell'interfaccia, la lente d'ingrandimento (spenta,
2×, 3×, 4×) e «Apri» per la tastiera su schermo.

La sezione *Bluetooth* ha l'adattatore con il suo interruttore, «Cerca»
(otto secondi, BR/EDR e LE insieme) e i dispositivi: quelli associati
con «Collega» o «Scollega» e «Dimentica», quelli trovati con «Associa».
Ogni azione va in un thread suo e la riga dice cosa sta facendo e come è
finita. Quando un'associazione ha bisogno dell'utente, da qualunque parte
sia partita (le Impostazioni, `bt pair`, un'app), si apre una finestra
come quella dei permessi (`gui/apps/btpair.rs`): il codice da confrontare
con «Associa» e «Annulla», il codice da scrivere sulla tastiera, o un
campo per quello che mostra il dispositivo.

La sezione *Data e ora* mostra l'ora, «Ora automatica» (l'ora dalla rete),
i fusi orari in una griglia di pulsanti e «Orologio del computer in UTC».
Il kernel tiene l'ora in UTC (`time::utc`) e la mostra nel fuso scelto
(`time::now`, `time::local`); i fusi sono regole POSIX con l'ora legale
(`tz.rs`, le stesse che legge glibc), senza file di zone nel kernel. L'ora
dalla rete viene da SNTP (`net/sntp.rs`: `pool.ntp.org`, poi Cloudflare e
Google) quando la rete si accende e poi ogni sei ore. L'orologio CMOS
tiene l'ora locale, come Windows: su un computer con tutti e due i sistemi
l'ora è la stessa; acceso l'interruttore, tiene l'UTC come Linux. I file
sono datati in UTC. Ai programmi Linux e Wine `/etc/localtime` dà il file
di tzdata del fuso (o uno fatto dalla regola, se manca), e il link porta
a `/usr/share/zoneinfo/<fuso>`, dove ICU legge il nome. Dalla shell:
`date`, `tz`, `tz list`, `tz set <fuso>`, `tz sync`, `tz test` (prove con
date vere di tzdata: ora legale di Roma, New York e Sydney, India, Cairo,
l'ora saltata).

La sezione *Rete e Wi-Fi* finisce con la scheda dell'**indirizzo IP**:
«Indirizzo automatico» acceso lo chiede al router (DHCP); spento, compaiono
tre campi, già riempiti con l'indirizzo in uso: indirizzo con il prefisso
(`192.168.1.50/24`), router e DNS (vuoto: il router). «Salva» controlla che
l'indirizzo sia di un computer e che il router stia nella stessa rete, poi
ogni scheda di rete, a filo o Wi-Fi, ricomincia con quell'indirizzo
(`net::set_manual`). Dalla shell: `net manual 192.168.1.50/24 192.168.1.1
[dns]`, `net auto`, `net test`.

La **ricerca** si apre scrivendo (Esc la chiude): ignora maiuscole e
accenti (`fold`), cerca nelle etichette delle righe e nei nomi delle
sezioni e mostra i risultati raggruppati per sezione. Le frecce scelgono un
risultato; Invio o un clic aprono la sezione e accendono per un momento la
riga trovata.

Per **aggiungere una riga** si modifica `Prefs::cards` in
`system/kernel/src/gui/apps/prefs.rs`: nella sezione giusta si aggiunge
`row("Etichetta", "Spiegazione", Ctl::…)` a una scheda (o una nuova
`card(vec![...])`). Va bene un controllo che già c'è (`Ctl::Info` per un
valore, `Ctl::Text` per una riga di testo, `Ctl::Themes`, `Ctl::Layout`…).
La ricerca la trova da sola, perché cerca nelle righe di `cards`. Un
controllo nuovo vuole una variante di `Ctl` e il suo disegno in
`draw_ctl`, la misura in `ctl_size`, le zone cliccabili in `parts` e
l'azione in `act`. Se cambia qualcosa dei colori, `act` restituisce
`Action::RedrawAll`. Una sezione nuova si aggiunge a `Section` e a
`SECTIONS` con nome, sfumatura e simbolo.

### La barra dinamica

La scrivania ha una sola superficie di sistema: la **barra dinamica**, in
basso al centro dello schermo principale, a 28 unità dal bordo. Non ci sono
altri pannelli: quando succede qualcosa la barra **cambia forma** (larghezza,
altezza e raggio degli angoli, 520 ms con un leggero rimbalzo) e il suo
contenuto si scambia (quello che esce sbiadisce in 200 ms e si rimpicciolisce
del 3%, quello che entra aspetta 80 ms e cresce fino alla misura piena).
Disegno e misure vengono da `docs/design/dynamic-bar/` (il documento e la
demo `reference/dynamic-bar-demo.html`, che vale dove i due non sono
d'accordo), con una scelta nostra: al posto del logo della demo ci sono il
marchio e la scritta di justOS.

| Stato | Forma (unità a 1440 × 1024) | Cosa mostra |
|---|---|---|
| a riposo | larga quanto serve × 68 | il dock (vedi [La scrivania](#la-scrivania)) |
| launchpad | 540 × 60 | la ricerca; sopra, le cartelle (o le app trovate) su un velo sfocato |
| blocco | 340 × 540, centrata sotto l'ora | iniziale, nome, PIN o password |
| centro di controllo | 712 × 316, con la pillola dell'account sopra | i riquadri; Wi-Fi e Bluetooth hanno una pagina loro (440 × 384) |
| centro notifiche | 712 × 316, la stessa testa | il mese e le notifiche ricevute |
| volume, luminosità | 400 × 68, 1,6 s | il simbolo, la barra e il valore |
| notifica | 490 × 92, 4,6 s | l'icona e il nome dell'app, titolo, testo |
| non disturbare | 300 × 56, 1,6 s | *Notifica silenziata* |
| musica | 620 × 196 (clic sulla canzone nella barra) | copertina, titolo, artista, avanzamento trascinabile, casuale, indietro, riproduci, avanti, ripeti |
| spegnimento | 420 × 180, poi 72 × 72 e un punto di 14 | *Spegnere il computer?* con *Annulla* e *Spegni*; poi una rotellina, la barra che diventa scura e lo schermo nero |
| carica | 330 × 68, 2,6 s | *In carica* e la percentuale quando si attacca l'alimentatore |
| sveglia | 560 × 152 (finché non si risponde) | la sveglia o il timer dell'Orologio che suona: l'ora, il nome, *Posticipa (9 min)* (*Ancora* per il timer) e *Ferma*; P posticipa, Invio o Esc fermano, le frecce e Tab scelgono il pulsante. Le sveglie suonano anche con l'Orologio chiuso: la scrivania guarda ogni minuto quelle salvate (`clock::system_tick`) |
| download | 440 × 68, 3,2 s | un'app del Negozio che si comincia a scaricare (il nome, la barra e la percentuale, o un pezzo che scorre finché la dimensione non si sa) e poi *Installata* |
| trasferimento | 440 × 68, finché il file si muove | un file che va al telefono o arriva dal telefono con Link: il nome, il telefono e l'avanzamento, nel cerchio di 18 a 16 dai bordi, concentrico con gli angoli della barra; Esc lo manda via. Che è arrivato lo dice la notifica di Link |

Come si comporta:

- Gli stati e le forme sono in `system/libs/justshell/src/bar.rs` (`Bar`,
  `BarState`), con le prove sul computer di sviluppo (`make check`): le
  forme, le durate degli stati che tornano da soli al dock, i passaggi
  vietati (dal blocco si esce solo sbloccando), la barra nascosta a schermo
  intero. Il disegno e i clic sono in
  `system/kernel/src/gui/desktop/shell.rs`.
- Sotto il centro di controllo, la musica e lo spegnimento la scrivania si
  scurisce; il launchpad, il blocco e lo spegnimento nascondono le finestre.
- Il vetro: dove sotto c'è solo lo sfondo, la barra mostra lo sfondo sfocato
  con una tinta scura; dove passa sopra una finestra, che non ha una copia
  sfocata, diventa scura opaca (il colore rgba(18, 18, 22, 0,85) reso opaco). Non c'è
  un vero `backdrop-filter`.
- I dati sono veri: Wi-Fi (`net::wifi`: stato, reti, connessione a una rete
  aperta o già salvata), Bluetooth (`bt`: acceso o spento, dispositivi),
  batteria (`acpi::power`), volume e luminosità (gli stessi di tastiera e
  Impostazioni), la canzone dell'app Musica (titolo, artista, durata,
  comandi, attraverso `App::media`).
- Si ridisegna solo quando qualcosa si muove: a riposo nessun fotogramma.
  Quando un movimento finisce si disegna ancora un fotogramma completo, così
  anche un fotogramma lento (QEMU senza accelerazione) non lascia la barra a
  metà strada.
- Dalla shell `notify <titolo> <testo> [icona]` manda una notifica per
  provarla; `anim slow <volte>` rallenta le animazioni della barra (per
  filmarle con `burst` di `scripts/gui-shots.py`), `anim normal` le riporta
  alla velocità giusta.
- Tutto si muove su una sola molla (`SPRING` in `justshell::anim`, 600 ms):
  veloce all'inizio, va oltre di circa il 4% a metà corsa e torna, una
  volta; larghezza, altezza e posto cambiano insieme, mai uno dopo
  l'altro. Chiudendo (la barra che torna dock, una goccia che rientra) la
  stessa molla non va oltre (`SETTLE`). Le gocce (`Drop`, la stessa per la
  notifica, il clic sulla pillola e la capsula della musica) salgono e si
  allargano insieme; quello che tengono si mette a fuoco (da 6 unità di
  sfocatura) dal 30% della corsa e, al rientro, va via per primo. Anche i
  contenuti della barra cambiano così: il nuovo si mette a fuoco sulla
  molla, il vecchio si sfoca e va via.
- Il collo fra due vetri (`Canvas::goo` in justgfx) è un minimo morbido dei
  campi di distanza dei due rettangoli arrotondati, in sedicesimi di pixel e
  numeri interi: c'è solo mentre sono a meno di metà della sua ampiezza
  (18 unità), e disegna solo quello che aggiunge, con il suo bordo.
- Rispetto al dock di prima mancano le capsule dei programmi che si avviano
  e del timer (il programma che parte ha la sua icona che rimbalza, la sua
  nota arriva come notifica), i separatori e le etichette delle icone, e le
  impostazioni *Dock compatto* e *Ingrandimento icone*.

### Le animazioni

Tutto ciò che si muove segue il tempo, non i fotogrammi: su un computer lento
si vedono meno fotogrammi ma l'animazione dura uguale.

| Cosa | Animazione |
|---|---|
| finestra che si apre | cresce dal 86% e compare in dissolvenza |
| finestra che si chiude | si rimpicciolisce e svanisce |
| riduci / riapri | la finestra si piega a genio nella sua icona della barra e ne esce (450 ms) |
| ingrandisci / ripristina | la finestra si allarga fino alla barra (o a tutto lo schermo) e torna |
| launchpad | lo sfondo si sfoca sotto un velo, la barra diventa la ricerca |
| dock | rimbalzo dell'icona all'avvio di un'app |
| barra dinamica | cambia forma in 520 ms con un leggero rimbalzo, il contenuto si scambia in dissolvenza; a schermo intero scende sotto il bordo e risale |
| menu | si aprono in un attimo, dalla barra verso l'alto |
| notifiche | la barra diventa la notifica e poi torna il dock |
| vista d'insieme | le finestre scivolano dal loro posto alla griglia, i desktop scendono dall'alto |
| cambio di desktop | il nome del desktop e i suoi pallini al centro, per un attimo |
| spegnimento | lo schermo sfuma nel nero con il logo |

Una finestra in movimento viene disegnata una volta in un'immagine a parte
(con la sua trasparenza) e poi solo spostata, scalata e sfumata: l'app non
si ridisegna a ogni fotogramma.

### Fluidità e fotogrammi

Il ciclo dell'interfaccia (`Looper::run` in `system/kernel/src/gui/ui.rs`,
con il passo in `system/kernel/src/gui/pace.rs`) disegna solo la parte dello
schermo che è cambiata, e **al massimo un fotogramma per periodo**: mentre
qualcosa si muove (un'animazione, il puntatore) disegna al ritmo scelto,
puntatore compreso; quando niente si muove non disegna niente. Il tick del
sistema resta a 1 kHz: il ciclo dorme fino al millisecondo giusto, ma le
scadenze sono tenute in nanosecondi (`time::uptime_ns`), così in media i
fotogrammi arrivano al ritmo scelto (a 240 Hz uno ogni 4 o 5 ms).

A riposo il ciclo dorme. Lo svegliano subito il mouse e la tastiera
(`input::wake_gui`) e la finestra di un programma che manda un'immagine
nuova (`window::present`). Entro un millisecondo lo svegliano anche le
finestre dei programmi Linux che hanno disegnato (il compositor Wayland), il
testo nuovo del Terminale (che lo mostra al fotogramma successivo, non al
`Tick`), le finestre nuove e le richieste di altri thread (risoluzione,
dimensione dell'interfaccia, Impostazioni, programmi Windows pronti): chi ha
qualcosa da mostrare chiama `input::wake_gui_soon`, che è un solo flag senza
lock, e il timer di sistema sveglia il ciclo al tick successivo. Ogni 100 ms il ciclo
manda alle app il loro `Tick` e intanto dà un'occhiata a tutto il resto, come
rete di sicurezza: a scrivania ferma si sveglia una decina di volte al
secondo, non più 125.

*Impostazioni → Schermo → Fluidità* sceglie il ritmo massimo: *Automatica*,
*60 Hz*, *120 Hz*, *144 Hz*, *240 Hz*. *Automatica* sarebbe la frequenza
dello schermo, ma oggi nessun driver la conosce (l'interfaccia video non la
porta e nessuno legge l'EDID), quindi vale 60 Hz. La scelta resta nelle
impostazioni (`fluidity`).

Dal Terminale (o dalla console seriale) `fps` dice come è andato l'ultimo
secondo; `fps 240` (o `60`, `120`, `144`, `auto`) cambia anche il ritmo:

```
cap 240 Hz (chosen)
last second: 239 frames, 0.0 ms each on average, 0.1 ms at most; longest gap 5.0 ms
loop: 253 wake-ups in the last whole second
```

*frames* sono i fotogrammi mostrati (anche quelli in cui si è mosso solo il
puntatore), *each* quanto ci è voluto a disegnarli, *longest gap* la pausa
più lunga tra due, *wake-ups* quante volte il ciclo si è svegliato. In QEMU
senza KVM il numero di fotogrammi è limitato dal processore emulato:
spostare una finestra costa decine di millisecondi a fotogramma, il solo
puntatore quasi niente.

## Le app di sistema

| App | Cosa fa |
|---|---|
| File | sfoglia i volumi: risorse a sinistra, cartelle e file a destra; doppio clic apre una cartella o il file con l'app giusta; **schede** (Ctrl+T o il **+**, Ctrl+W chiude, Ctrl+Tab passa alla successiva, *Apri in una nuova scheda* sulle cartelle); tasto destro per aprire, **Apri con** (un'altra app del sistema, una volta sola), rinominare (anche F2), spostare nel Cestino (Canc), creare una cartella; nel Cestino eliminare o svuotare; **selezione multipla** (Ctrl+clic, Maiusc+clic, Ctrl+A) e **trascinamento** tra cartelle, schede e finestre; le immagini (QOI, PNG, JPEG, GIF) mostrano la loro **miniatura** al posto dell'icona, fatta da un thread a parte (`gui/thumbs.rs`) mentre si guarda: prima quelle in vista, l'icona finché non è pronta e per sempre per i file oltre 20 MiB, le foto oltre 16 megapixel e quelli che non si leggono; le miniature (fino a 8 MiB) si ricordano per percorso, dimensione e data di modifica; **ricerca** (Ctrl+F, la lente o basta scrivere in una cartella, vedi [La ricerca in File](#la-ricerca-in-file)); **anteprima rapida** come su macOS: Spazio su un file o una cartella apre una scheda sopra la cartella con la foto (adattata, mai ingrandita), le prime 200 righe di un file di testo (i primi 16 KiB, se sono UTF-8 senza byte nulli) o l'icona grande con il tipo; sotto tipo, dimensione e data. Le frecce passano all'elemento accanto, Invio lo apre, Spazio, Esc o un clic fuori la chiudono |
| Editor di testo | a sinistra i file recenti (un clic li apre), a destra il file con nome e cartella, annulla e ripeti (Ctrl+Z, Ctrl+Y), trova (Ctrl+F, «1 di 3», le parole evidenziate, F3), sostituisci uno o tutti (Ctrl+H), vai alla riga (Ctrl+G), menu della vista (testo più grande o più piccolo, Ctrl+più e Ctrl+meno, carattere monospaziato, numeri di riga, da soli per il codice), rientro e elenchi che continuano con Invio; la barra di stato dice riga, colonna, parole, caratteri e se è salvato. Nuovo, Apri, Salva, Salva con nome (Ctrl+N, Ctrl+O, Ctrl+S, Ctrl+Maiusc+S); alla chiusura salva da solo |
| Note | note in `sys:/home/Note`, la prima riga è il titolo; a sinistra le fissate e poi Oggi, Ieri, Ultimi 7 giorni..., con la ricerca in tutto il testo (sotto il titolo la riga trovata, nella nota le parole evidenziate); elenchi puntati e numerati che continuano con Invio (Ctrl+L), fissa (Ctrl+P), nel Cestino dopo aver chiesto (Ctrl+Canc), Alt+Su e Alt+Giù per passare da una nota all'altra; si salvano mentre si scrive |
| Promemoria | a sinistra le liste smart (Oggi, Programmati, Tutti, Contrassegnati, Completati) con i conteggi e le proprie liste, ognuna col suo colore (Nuova lista); a destra il campo per aggiungere e i promemoria: un clic sul cerchio li spunta, quello scelto ha sotto una striscia per il giorno (Nessuno, Oggi, Domani, Tra 7 giorni), il contrassegno e l'eliminazione. Tastiera: Ctrl+N o N scrive, Su e Giù scelgono, Spazio spunta, F contrassegna, O D W danno oggi, domani, tra una settimana, 0 nessun giorno, Canc elimina, Ctrl+1..5 le liste smart; in `sys:/home/Promemoria.txt`, leggibile ovunque |
| Calendario | il mese o la settimana (Ctrl+1, Ctrl+2) con le feste italiane (anche Pasqua e Pasquetta) e i propri eventi; a sinistra un mese piccolo e gli eventi del giorno scelto. Un evento si apre in una scheda: titolo, giorno, tutto il giorno o dalle alle, colore, Elimina. Le frecce muovono il giorno, Pag su e Pag giù il mese (la settimana), T oggi, Invio un evento nuovo, doppio clic su un giorno o un'ora pure; salvati in `sys:/home/Calendario.txt` |
| Orologio | barra laterale con Ora del mondo, Sveglie, Cronometro e Timer (ognuna dice cosa sta facendo) e un quadrante con l'ora qui; città da aggiungere tra i fusi di justOS (con giorno o notte e differenza di ore) e da togliere; sveglie con ora, nome e giorni in cui si ripetono, un interruttore, «Posticipa» di 9 minuti, che suonano anche con la finestra ridotta a icona; cronometro con i centesimi e i giri (il migliore in verde, il peggiore in rosso); timer con anello, durate pronte, una durata qualsiasi («7:30», «90», «1:15:00»), +1 e +5 minuti; tutto da tastiera (Ctrl+1..4, Spazio, L, Ctrl+N) |
| Calcolatrice | barra laterale con Base e Scientifica, la cronologia dei calcoli (un clic riprende il risultato) e la memoria; espressioni intere con la precedenza giusta (potenze, poi × e ÷, poi + e −) e le parentesi, l'espressione sopra il numero; Scientifica aggiunge x², √, xʸ, 1/x, π, e, n! e M+/MR; = ripete l'ultima operazione; tutto da tastiera (cifre, + - x / ^ ( ) % !, Invio, Backspace, Esc, M, N, R, Ctrl+C e Ctrl+V); virgola fissa con dodici decimali |
| Foto | le immagini (PNG, JPEG, GIF, QOI) di Immagini, Scrivania e Scaricati e gli sfondi; a sinistra gli album (Tutte, Preferite, Le mie immagini, Sfondi) e lo sfondo attuale, a destra la griglia in tre taglie (Ctrl+più e Ctrl+meno). Una foto aperta ha sotto la striscia delle vicine e i pulsanti Preferita (F), Dettagli (I: pixel, dimensione, data, cartella), Usa come sfondo (anche una foto propria) e Mostra in File; le frecce muovono nella griglia e tra le foto, Esc torna indietro, Ctrl+1..4 gli album |
| Musica | i file MP3, FLAC e WAV di `Musica` e i suoni di sistema (tre brani di esempio), con titolo, artista e album letti dai file; un brano si decodifica mentre suona, senza caricarlo intero in memoria; a sinistra la libreria (Tutti i brani, La mia musica, Suoni di justOS, Preferiti) e cosa suona, a destra i brani con la ricerca (Ctrl+F), Riproduci e Casuale, il cuore dei preferiti (L); sotto il lettore: casuale (S), precedente, riproduci, successivo, ripeti (R), la barra del brano (si sposta al rilascio) e il volume (Ctrl+Su e Ctrl+Giù). Spazio riproduce e mette in pausa, Sinistra e Destra dieci secondi, Ctrl+Sinistra e Ctrl+Destra il brano prima e dopo |
| Anteprima | un'immagine (QOI, PNG, JPEG, GIF) aperta da File, con le altre della stessa cartella nella barra laterale e le frecce per passare dall'una all'altra; zoom (Adatta, 100%, + e −, rotella, doppio clic) e trascinamento quando è ingrandita; rotazione a destra e a sinistra (solo sullo schermo); dettagli (tipo, pixel, peso, data, cartella); «usa come sfondo» e «apri la cartella»; da tastiera ← →, + − 0 1, R, I |
| Negozio | le app di `sys:/store` e del catalogo per categoria, con la loro pagina; installa, apre, rimuove; tutto da tastiera: frecce sulle schede, Invio apre la pagina e poi installa, Spazio installa, Canc rimuove, Backspace torna indietro, Ctrl+1…0 le categorie, Ctrl+F cerca (o basta scrivere), Ctrl+U gli aggiornamenti, Ctrl+R li controlla |
| Impostazioni | tredici sezioni con ricerca: nome e configurazione iniziale, rete, tema e sfondo, risoluzione e dimensione dello schermo, volume e suono all'avvio, Bluetooth, tastiera, data e ora, password e blocco, permessi delle app, accessibilità, app predefinite, aggiornamenti (vedi [Le Impostazioni](#le-impostazioni)); tutto da tastiera: ↑↓ o Ctrl+↑↓ le sezioni, Tab e Maiusc+Tab passano da un controllo all'altro (un anello mostra quale), Invio o Spazio lo premono, ←→ si spostano nella riga o regolano il volume, Esc lascia il controllo, Ctrl+F cerca (o basta scrivere) |
| Gestione attività | barra laterale con *Processi*, *CPU*, *Memoria*, *Rete* e *Disco*, ognuna con il suo grafico dell'ultimo minuto; *Processi* è una tabella di app aperte, programmi senza finestra e justOS (con i suoi thread) per nome, CPU, memoria, thread e PID: si ordina con un clic sulla colonna, si filtra scrivendo, una finestra si porta davanti (doppio clic, Invio) o si chiude, un programma si termina dopo una conferma (tasto, Canc o tasto destro); le altre viste mostrano ogni processore, la memoria in uso / cache / libera, i byte ricevuti e inviati, quelli letti e scritti sui dischi; Ctrl+1…5 cambia vista |
| Tastiera su schermo | una tastiera con la disposizione del sistema (italiana o US) che galleggia sopra le finestre e scrive in quella in primo piano senza prenderle il fuoco, anche nei programmi Linux e Windows: Maiusc, Ctrl, Alt e Alt Gr valgono per un tasto, Bloc Maiusc finché non si ripreme; i simboli di Alt Gr sono scritti piccoli sui tasti, e un tasto tenuto premuto si ripete |
| Lente d'ingrandimento | un riquadro che segue il puntatore e ingrandisce 2, 3 o 4 volte (Just++ e Just+-, Just+Esc la spegne, o dalle Impostazioni) |
| Emoji e simboli | un pannello galleggiante con tre schede: le emoji (a colori, Noto Color Emoji, divise in gruppi con le recenti in cima), i simboli (frecce, valute, matematica, lettere accentate) e la cronologia degli appunti (le ultime 25 cose copiate; un clic le incolla, la × le dimentica). Si apre con Just+. e Just+V |
| Paint | disegno a mano libera con matita, pennello ed evidenziatore, gomma, secchiello, linee, rettangoli ed ellissi, contagocce; 12 colori e tre spessori, annulla e ripeti; apre e salva in `sys:/home/Immagini` |
| Strumento di cattura | Just+Maiusc+S ferma lo schermo e lo scurisce: si trascina un'area, o si sceglie una finestra o tutto lo schermo, anche dopo 3, 5 o 10 secondi; il ritaglio va in `Immagini/Ritagli` e si apre per scriverci sopra o evidenziare |
| Registratore di suoni | registra dal microfono in WAV (mono, 48 kHz) in `Musica/Registrazioni`, con il livello mentre registra; a sinistra le registrazioni da riascoltare o eliminare. Chiede il permesso del microfono la prima volta; Spazio o R avvia e ferma |
| Gestione disco | i dischi a sinistra, a destra le partizioni disegnate in scala con quanto sono piene, il file system, lo spazio libero; *Apri* le mostra in File, *Espelli* stacca un disco rimovibile |
| Fotocamera | l'immagine dal vivo e *Scatta*, che salva in `Immagini/Rullino`; chiede il permesso. Le webcam USB (UVC) arrivano dal driver `uvc` (vedi [docs/driver.md](driver.md)): accese solo mentre la Fotocamera guarda, spente 2 secondi dopo; c'è anche la fotocamera di prova (`camera test` dalla console seriale); `camera grab <id>` accende una camera e stampa la misura e quattro colori della prima immagine |
| Da Windows a justOS | la guida per chi arriva da Windows: Start, barra delle applicazioni, Esplora file, Pannello di controllo, Task Manager, Win+D/L/Tab/V/., Strumento di cattura, programmi .exe, dischi NTFS, accessibilità, ognuno con il posto e i tasti giusti in justOS |
| Info sistema | barra laterale con Panoramica (versione, nome del dispositivo, processore, memoria, schermo, grafica, audio, energia, avvio sicuro, da quanto è acceso), Memoria (in uso, cache dei dischi, libera), Archiviazione (i volumi con lo spazio), Dispositivi (con il driver o senza; filtro «Senza driver»; un clic mostra bus, ID, classe e revisione) e Aggiornamenti (stato, cerca e installa, le due copie di justOS e il ritorno a quella prima); «Copia le informazioni» mette tutto negli appunti; Ctrl+1..5, Su e Giù, Ctrl+C |
| Terminale | la shell di justOS: l'unico posto dove si vedono le righe di comando; nella barra laterale i comandi divisi per tipo (File, Sistema, Rete, App, Altro) con cosa fanno e un campo per cercarli: un clic scrive il comando, un doppio clic lo esegue; «Pulisci» e «Copia tutto»; il mouse seleziona il testo (doppio clic: una parola), Ctrl+Maiusc+C copia, Ctrl+Maiusc+V incolla, Ctrl+Maiusc+F cerca un comando; `help` elenca i comandi e `help <comando>` ne spiega uno, in italiano; i nomi dei comandi e le loro parole chiave (`drv list`, `sysupdate check`) restano in inglese |

### La ricerca in File

Ctrl+F, la lente accanto al **+** o una lettera scritta mentre si guarda
una cartella aprono la ricerca: il campo prende il posto del nome della
cartella, sotto c'è dove cercare (la cartella da cui si è partiti, la Home,
*Ovunque*, cioè tutti i dischi) e un menu per il tipo (cartelle, documenti,
immagini, musica, video, archivi, codice). Con un tipo scelto e niente
scritto si vedono tutte le cose di quel tipo.

- **Per nome**, con i punteggi di `justshell::filesearch` (provati sul
  computer di sviluppo con `cargo test -p justshell`): il nome intero, poi
  il nome senza estensione, l'inizio, l'inizio di una parola (anche in
  `camelCase` e tra lettere e cifre), un pezzo in mezzo, le **iniziali**
  («ddr» trova «Documento Di Ricerca»), le lettere in ordine poco distanti
  e, da cinque lettere, **un errore di battitura** (due da otto). Maiuscole e
  accenti non contano; più parole devono esserci tutte, in qualunque ordine;
  tra virgolette si cercano attaccate. Le lettere trovate sono illuminate.
- **Per contenuto**, da tre lettere: i file di testo (fino a 256 KiB) che
  dicono quello che si è scritto, sotto quelli trovati per nome, con la riga
  e le parole illuminate. Anche qui senza accenti («perche» trova «perché»).
- **Ordine**: punteggio, poi le cose meno in profondità, le più recenti, il
  nome. Ogni riga dice dove si trova la cosa («Home › Documenti › Lavoro»),
  quando è stata cambiata e quanto è grande; le immagini hanno la miniatura.
- **Senza attese**: le cartelle si leggono qualche millisecondo per
  fotogramma (`gui/apps/filefind.rs`), i risultati arrivano mentre si cerca
  e una lettera in più confronta di nuovo quello che è già in memoria, senza
  il disco. Il Cestino, le cose nascoste e una cartella raggiunta due volte
  restano fuori; al più 150 000 cose per ricerca.
- **Tastiera e mouse**: frecce per scorrere, Invio apre (la prima se nessuna
  è scelta), Esc torna alla cartella, Canc sposta nel Cestino dopo un clic;
  tasto destro per *Apri*, *Mostra nella cartella* (apre la cartella con la
  cosa già selezionata) e *Sposta nel Cestino*; i risultati si trascinano
  come i file di una cartella.

## Il Negozio e le app installabili

Il Negozio installa programmi veri, separati dal sistema: ognuno gira in
modalità utente nel suo spazio di indirizzi e apre una finestra sulla
scrivania con le chiamate di sistema `WIN_*` (vedi
[programmi](programmi.md#programmi-con-una-finestra)). Ce ne sono sei:

| App | Categoria | |
|---|---|---|
| 2048 | Giochi | le tessere da unire, con animazioni e record |
| Campo minato | Giochi | tre livelli, bandierine con il tasto destro |
| Serpente | Giochi | sempre più veloce, record salvato |
| Sudoku | Giochi | partite sempre nuove con una sola soluzione, matita, errori in rosso |
| Tris | Giochi | contro il computer (in *Difficile* non perde mai) |
| Disegno | Creatività | matita, pennello, gomma, forme, secchiello, colori; salva in `Immagini` |

e due programmi per il Terminale, BusyBox e Lua (Linux). Ogni pacchetto è una
cartella `sys:/store/<id>` con il programma (`app`), l'icona (`icon.qoi`) e
una scheda (`info`: nome, categoria, descrizione, versione, tipo). Installare
copia questi file in `sys:/apps`; da lì le app compaiono in Applicazioni. Dal
Terminale: `install`, `install <nome>`, `uninstall <nome>`.

Un pallino nell'angolo in alto a destra dell'icona dice da dove viene
un'app: blu (una finestra) per Windows, arancione (un terminale) per Linux,
verde (un telefono) per Android. Le app di justOS e quelle in justScript non
lo hanno. In cima all'elenco un gruppo di pulsanti (*Tutte*, *Windows*,
*Linux*, *Android*, *justOS*, anche nel menu *Provenienza*) mostra solo le
app che vengono da lì, e la pagina di un'app ha la colonna *Provenienza*. Android si riconosce dalla categoria `android` o dall'etichetta
`android`/`apk` della scheda.

Le app del catalogo che vengono dai pacchetti Linux (LibreOffice, GIMP,
Inkscape, Blender, Thunderbird…) hanno la loro icona vera: justOS la porta
con sé in `sys:/system/store-icons/<id>.qoi` (presa dai pacchetti di Ubuntu,
fonti e licenze nel README della cartella). Quelle che non ne hanno una, come
i programmi per il Terminale, restano una tessera con le iniziali.

## Schermo e suono

Con un driver video (`bochsvga`, `vmsvga`, `virtiogpu`: le schede delle
macchine virtuali) *Impostazioni → Schermo* elenca le risoluzioni comuni
che lo schermo offre; un clic la cambia subito, e justOS la riprende a ogni
avvio. Senza driver resta la risoluzione scelta dal firmware. Dal
Terminale: `display` elenca, `display 1920x1080` cambia.

Sugli schermi ad alta densità l'interfaccia raddoppia: tutto è misurato in
*unità*, e da 2560×1440 in su (se restano almeno 800×600 unità) ogni unità
è di 2×2 pixel. Il testo non viene ingrandito ma disegnato da un secondo
atlante di glifi fatto al doppio della misura (`fonts@2x.bin`), le icone e
gli sfondi sono ridotti dagli originali grandi, il puntatore è ridisegnato
alla nuova misura: stessa disposizione, il doppio dei dettagli. *Impostazioni
→ Schermo* (quando lo schermo è abbastanza grande) sceglie tra *Auto*,
*100%* e *200%*; dal Terminale `display scale auto|1|2`. La scelta resta
nelle impostazioni.

### Più monitor

Con più monitor (oggi `virtiogpu`, in QEMU `-device
virtio-gpu-pci,max_outputs=2`) lo schermo è uno solo, diviso fra i monitor
messi uno accanto all'altro, allineati in alto, ognuno alla sua
risoluzione: il principale a quella scelta in *Impostazioni → Schermo*,
gli altri a quella scelta per loro (`display size N LxA`, `display size N
auto` per tornare alla loro) o, senza scelta, a quella che il monitor
chiede (dall'EDID, o la finestra di QEMU). Lo schermo è largo quanto tutti
e alto quanto il più alto; la parte che nessun monitor mostra (sotto quelli
più bassi) il puntatore non la raggiunge: resta sul monitor più vicino.
La scala dell'interfaccia è quella del principale. Duplicati, mostrano
tutti la risoluzione scelta. Uno è il
*principale*: lì stanno l'orologio e la barra dinamica, e lì si aprono il
launchpad, la vista d'insieme, le notifiche, i menu della barra e il centro
di controllo. Lo sfondo copre ogni monitor, scalato alla sua
misura; il blocco schermo li copre tutti (l'ora e l'account sul
principale).

Una finestra appartiene al monitor che ha il suo centro: lì si massimizza
(e a tutto schermo riempie quel monitor soltanto; la barra si nasconde solo
se il monitor è il principale), lì si aggancia a metà o a un quarto, e il
bordo fra due monitor non aggancia: il puntatore lo attraversa e la
finestra trascinata passa all'altro. Una finestra nuova si apre sul
monitor del puntatore, un dialogo su quello della sua finestra.

*Impostazioni → Schermo → Monitor* (solo con più monitor collegati) li
disegna come stanno, in proporzione fra loro, con lo sfondo e un numero,
l'orologio e il dock sul principale: un clic su un monitor lo rende principale, *Scambia* inverte
destra e sinistra, *Duplica* fa mostrare a tutti la stessa scrivania. Le
scelte restano nelle impostazioni (`monitors=`, `primary=`, `mirror=`,
`monitor-sizes=` con `uscita:LxA` per ognuno). Il monitor che diventa
principale tiene la sua risoluzione.
Dal Terminale: `display` elenca i monitor, `display primary N`,
`display order N,N`, `display mirror on|off` e `display size N LxA|auto`
(N è il numero
dell'uscita). Un monitor collegato o staccato mentre justOS gira fa
ridisporre lo schermo da sé: le finestre restano sul loro monitor, o vanno
sul più vicino se il loro se n'è andato.

Fino alla scrivania (avvio e configurazione iniziale) i monitor mostrano
tutti la stessa immagine. Wayland annuncia un `wl_output` per monitor, il
principale per primo.

Con una scheda audio (`hda`, `ac97`) la scrivania suona una breve melodia
quando compare (si può spegnere), il volume si regola dal centro di
controllo e dalle Impostazioni, e Musica e Orologio suonano. Dal Terminale:
`play file.wav`, `tone 440 500`, `volume 60`. Senza scheda audio il volume
nel centro di controllo è spento e grigio e non si sposta, l'altoparlante
nella barra è sbiadito e *Impostazioni → Suono* dice che manca la scheda.

## Le lingue

L'interfaccia è scritta in italiano nei sorgenti e si mostra in inglese,
italiano o tedesco: Impostazioni › Generale › Lingua, o il primo passo
della configurazione iniziale (inglese di partenza), e cambia subito in
ogni finestra. I testi si traducono dove si disegnano e si misurano: il
font atlas di `justgfx` (e le maiuscole di `justkit` e di `gui/ui.rs`)
chiama `justlang::tr`, che cerca il testo nel catalogo della lingua
(`system/libs/justlang/src/en.txt`, `de.txt`). Così nessuna delle migliaia
di chiamate ai testi va toccata.

- Un catalogo è a coppie: il testo italiano su una riga, la traduzione
  sotto, una riga vuota tra le coppie. `{}` è una parte che cambia
  (`{} risultati` → `{} results`), `{2}` la prende fuori ordine; `\n` e
  `\t` sono un a capo e un tab. Le parti sono tradotte a loro volta.
- I nomi di giorni e mesi nelle date ("Domenica 20 dicembre", "Dom 20
  Dic") si traducono parola per parola; `justlang::weekday`,
  `weekday_letter` e `month` per chi li vuole già nella lingua.
- Quello che scrive chi usa il computer non si traduce: i campi di testo
  disegnano con `justlang::Raw`.
- La tastiera tedesca (QWERTZ, con ä ö ü ß e AltGr per @ € µ) si sceglie in
  Impostazioni › Tastiera e nella configurazione; il font ha le lettere
  tedesche.
- Ai programmi Linux arriva `LANG` della lingua scelta (`en_US.UTF-8`,
  `it_IT.UTF-8`, `de_DE.UTF-8`, compilati nell'immagine).
- `tools/lang/check.py en` conta i testi dei sorgenti che il catalogo non
  ha (`--list` li elenca, `--append` li aggiunge da tradurre); quello che
  sembra interfaccia ma non lo è va in `tools/lang/ignore.txt`.
- `tools/lang/screens.py <immagine> en|de <cartella>` lo prova dal vivo:
  avvia una copia dell'immagine in QEMU nella lingua, apre tutte le app
  dal launcher (uno screenshot ciascuna), il centro di controllo, le
  scorciatoie e la vista d'insieme, poi chiede alla shell i testi disegnati
  che il catalogo non ha (`lang misses`) e segnala quelli che sembrano
  italiani. Esce con 1 se ne trova.

## Com'è fatta

L'interfaccia è nel kernel, in `system/kernel/src/gui`; il disegno è una
libreria condivisa con i programmi, `system/libs/justgfx`. Niente librerie
esterne.

| File | Contenuto |
|---|---|
| `justgfx` (`gfx.rs`, `font.rs`, `qoi.rs`) | superfici e disegno: rettangoli arrotondati antialiasati, il riflesso sul bordo (`sheen_round`), i pixel morbidi (`soft_grid`), trasparenze (anche su livelli trasparenti), sfumature, ombre, sfocatura, linee, archi, ridimensionamento; il testo dall'atlante dei glifi; le immagini QOI (lettura e scrittura). Solo aritmetica intera |
| `text.rs`, `res.rs` | i caratteri e le icone di sistema, gli sfondi |
| `thumbs.rs` | le miniature delle immagini per File: un thread che legge a pezzi, decodifica e rimpicciolisce, una cache limitata in byte e in voci |
| `splash.rs`, `setup.rs`, `desktop.rs` | avvio, configurazione guidata, scrivania, finestre e animazioni; `desktop/shell.rs`: la barra dinamica |
| `wm.rs` | le finestre e l'interfaccia `App` delle app |
| `window.rs` | le finestre dei programmi in modalità utente |
| `ui.rs` | i colori di just UI, il vetro e le superfici, pixel morbidi, i componenti comuni (pulsanti, cursori, interruttori, campi, controlli segmentati) fatti con `justkit` (`ui::kit()`), i simboli di Lucide (`ui::symbol`), animazioni (`Anim`, curve di accelerazione), appunti, il ciclo degli eventi |
| `textarea.rs` | il testo su più righe di Editor, Note |
| `apps/` | le app di sistema |

Il disegno avviene in un buffer in memoria; sullo schermo si copia solo la
parte che cambia. Un'app può dire quale parte del suo contenuto è cambiata
(`App::changed`): il cursore che lampeggia nel Terminale o nell'Editor
ridisegna una cella, non la finestra, e l'output del Terminale solo le
righe nuove. Il puntatore (una punta di freccia rivolta in alto a sinistra, con la
tacca dietro e tutti gli angoli molto arrotondati, bianca dentro un bordo nero spesso) è
disegnato direttamente sullo schermo, così muoverlo non ridisegna nulla. Una copia sfocata dello sfondo, calcolata una
volta sola, serve dietro Applicazioni, la vista d'insieme e il blocco. I clic del mouse vengono
messi in coda dal driver, così un clic rapido non si perde anche se la
scrivania sta disegnando un'animazione.

Ciò che sta fermo (lo sfondo, i widget, le finestre) è tenuto in una sola
immagine grande come lo schermo (`desktop/backdrop.rs`): un fotogramma la
copia e disegna solo ciò che si muove, cioè la barra, Applicazioni, un menu,
una finestra trascinata o che si apre. `Looper::damage` dice che qualcosa è
cambiato, e quella parte dell'immagine si ridipinge; `Looper::damage_over`
che si è mosso solo qualcosa sopra. Nel dubbio si usa `damage`: costa di più,
ma non lascia mai sullo schermo un disegno vecchio. Una finestra tutta
coperta non si disegna. Se la memoria libera è meno di otto volte
l'immagine, si disegna tutto ogni volta.

La console di testo continua a esistere: con la grafica attiva è una griglia di
80x25 caratteri che la finestra Terminale disegna, e la tastiera passa alla
shell solo quando il Terminale è in primo piano.

## Le risorse

Caratteri, icone, sfondi e suoni sono generati in fase di sviluppo da script
Python (`tools/assets/`) e salvati nel repository; per ricostruire justOS non
servono.

- `gen_fonts.py` → `system/kernel/assets/fonts.bin`: Allo (il carattere di
  just UI, di Josh Puckett) e DejaVu Sans Mono (licenze in
  `system/kernel/assets/LICENSES.md`); una copia va in
  `sys:/system/fonts.bin` per i programmi. Con `--sharp` gli stessi
  caratteri al doppio della misura (`fonts@2x.bin.gz`, per gli schermi ad
  alta densità; i programmi lo trovano in `sys:/system/fonts@2x.bin`).
  Allo va anche in `/usr/share/fonts/truetype/justos` per i programmi Linux
  (il tema GTK e Wine lo usano).
- `gen_pixicons.py` → `rootfs/system/gui/icons.qoi`: le icone di app,
  cartelle e file, da `tools/assets/src/ticly-sequoia`: quelle del tema
  **Ticly Sequoia** (il tema icone di ArcBase desktop; quelle che il tema
  ha solo in SVG disegnate a 256 pixel con Chromium) e quelle di justOS in
  plastica satinata (le app e i giochi del Negozio). Lo script le
  ingrandisce un poco perché il corpo (l'80 % dell'immagine) riempia la
  cella come le altre. Con `--store` le icone dei giochi del Negozio. I
  simboli dell'interfaccia non sono qui: sono quelli di Lucide, le icone di
  just UI (`gen_symbols.py`); nessuna icona è più disegnata a pixel. Basta
  Pillow.
- `gen_symbols.py` → `rootfs/system/gui/symbols.bin`: i simboli di Lucide
  (i simboli di just UI) in un atlante come quello dei caratteri, a 20 e a 40
  pixel; i nomi sono quelli della tabella di justScript
  (`system/libs/arcc-core/src/ui/icons.rs`). Basta Pillow.
- `gen_pixel.py` → `rootfs/system/gui/wallpapers/pixel.qoi`: lo sfondo
  predefinito, le Dolomiti al tramonto in grandi pixel con il retino
  ordinato (Bayer) nei colori caldi di justOS; basta Pillow.
- `gen_wallpapers.py` → `rootfs/system/gui/wallpapers/`: due sfondi
  (Tramonto, Notte) dipinti con rumore e sfumature.
- `gen_sounds.py` → `rootfs/system/sounds/avvio.wav`, il suono d'avvio, e i
  tre brani di `rootfs/home/Musica`, composti e sintetizzati dallo script.

`make assets` li rigenera (servono Python 3, Pillow e numpy).

## Provarla

`make run` apre justOS in una finestra di QEMU. `make shots` avvia justOS senza
schermo, lo guida con mouse e tastiera (`scripts/gui-shots.py`, attraverso
QMP) lungo `scripts/gui/tour.txt` (i dieci passi della configurazione iniziale, ogni app, il Negozio che
installa e avvia un gioco) e salva le schermate in `build/shots/`; con
`SCREEN=1920x1080` le coordinate del giro si riferiscono a uno schermo di
quella misura. Con `HEADS=2` (e `-vga none -device
virtio-gpu-pci,max_outputs=2,id=gpu`) ogni schermata salva anche ogni
monitor a parte, e i passi `plug`/`unplug` collegano e staccano il secondo
monitor; `SCREEN` è allora tutto lo schermo (due 1280×800: `2560x800`).
