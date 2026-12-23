# I driver di justOS

In justOS un driver è un **pacchetto**: un file `.jdp` che contiene un
manifesto di testo e il modulo compilato. Il kernel legge i manifesti, li
confronta con l'hardware e carica da solo il driver giusto. Installarne uno
vuol dire solo mettere il pacchetto dove il kernel lo trova.

## Come vengono scelti e installati

All'avvio il kernel enumera i dispositivi: il bus PCI e i dispositivi di
piattaforma (il controller PS/2 con tastiera e mouse). Ogni dispositivo
diventa un `DeviceInfo` con id, bus, vendor/device, classe, IRQ, risorse
(BAR) e, per quelli di piattaforma, un nome come `ps2-keyboard`.

Altri dispositivi li aggiungono i driver stessi: il driver di un
controller USB aggiunge ogni interfaccia di ogni dispositivo collegato
(`device_add`), come figlio del controller, e la toglie quando il
dispositivo viene scollegato (`device_remove`). Per quei dispositivi la
scelta del driver funziona esattamente come per quelli PCI.

I pacchetti stanno in tre posti:

| Dove | Cosa |
|---|---|
| `boot:/drivers` | il **pacchetto di avvio** (boot pack): i driver che servono prima che il disco di sistema sia montato. Il loader lo carica in memoria insieme al kernel |
| `boot:/system` | gli altri driver che vengono con il sistema, nello stesso pacchetto: arrivano e se ne vanno con la sua versione (vedi gli [aggiornamenti A/B](architettura.md#aggiornamenti-del-sistema-ab)) |
| `sys:/system/drivers` | il **magazzino** (driver store): i driver aggiunti dopo (`drv add`, `sys:/inbox`), anche versioni più nuove di quelli del sistema |

Per ogni dispositivo senza driver, il gestore:

1. valuta le regole `match` di tutti i manifesti. Una regola più specifica
   vale di più: un id PCI o USB esatto o un nome di piattaforma vale 100,
   `pci-vendor` (tutti i dispositivi di un produttore in una classe) 80,
   `pci-class` o `usb-class` classe:sottoclasse:interfaccia 60,
   classe:sottoclasse 40, la sola classe 20;
2. a parità di punteggio sceglie la versione più recente; a parità di
   versione preferisce il magazzino ai driver del sistema, e questi al
   pacchetto di avvio;
3. carica il modulo (una volta sola, anche se serve a più dispositivi) e
   chiama `probe` sul dispositivo. Se `probe` rifiuta, prova il candidato
   successivo.

Questo succede in tre momenti:

- **all'avvio**: prima con i driver di `boot:/drivers` (così si monta
  `sys:`), poi con tutti gli altri e il magazzino;
- **dopo ogni scansione** dei dispositivi (`dev scan`);
- **quando arriva un pacchetto nuovo**. Il thread `drvmon` controlla
  `sys:/inbox` ogni due secondi. Un pacchetto lasciato lì viene verificato
  (formato, CRC, manifesto, versione dell'ABI), spostato nel magazzino e
  installato. Un pacchetto non valido viene rinominato in
  `<nome>.jdp.rejected`, con il motivo nel giornale (`log`).

Se arriva una versione più nuova di un driver già in esecuzione, la vecchia
viene scaricata e sostituita subito, se il driver lo permette (cioè se ha
`remove`). Altrimenti la sostituzione avviene al riavvio.

### Comandi

```
dev                  dispositivi, con il driver di ognuno
dev 5                dettagli del dispositivo 5
dev scan             cerca hardware nuovo e installa i driver mancanti
drv                  tutti i driver: dove si trovano e se sono in uso
drv info <nome>      manifesto, file, dispositivi gestiti
drv add <file.jdp>   installa un pacchetto (come l'inbox, ma subito)
drv remove <nome>    toglie il driver dal magazzino e, se può, lo scarica
drv reload <nome>    scarica e ricarica un driver
drv inbox            controlla l'inbox adesso
```

Dal computer di sviluppo si può mettere un pacchetto nell'inbox di
un'immagine senza avviarla:

```sh
tools/target/release/justtool fs build/justos.img put mio.jdp /inbox/
```

## Il manifesto

Righe `chiave = valore`. `#` inizia un commento. Le chiavi sconosciute
vengono ignorate, così un manifesto più nuovo si carica anche su un kernel
più vecchio.

```text
# Intel PRO/1000 Ethernet.
name        = e1000                 # obbligatorio: nome unico del driver
version     = 1.0.0                 # obbligatorio: major.minor.patch
class       = network               # storage, input, network, display, other
description = Intel PRO/1000 Ethernet
author      = justOS
boot        = no                    # yes: va nel pacchetto di avvio
match       = pci 8086:100e         # vendor:device (esadecimale)
match       = pci 8086:10d3
```

Le regole `match` possibili:

| Regola | Esempio | Significato |
|---|---|---|
| `pci VVVV:DDDD` | `pci 1af4:1001` | un modello preciso |
| `pci-vendor VVVV CC[:SS]` | `pci-vendor 10de 03` | ogni dispositivo di un produttore in una classe (qui: le schede video NVIDIA), per chi ha troppi id da elencare |
| `pci-class CC[:SS[:PP]]` | `pci-class 01:06:01` | una classe PCI (qui: SATA AHCI) |
| `usb VVVV:PPPP` | `usb 0781:5567` | un modello USB preciso (vendor:product) |
| `usb-class CC[:SS[:PP]]` | `usb-class 08:06:50` | una classe di interfaccia USB (qui: disco, SCSI, bulk-only) |
| `platform <id>` | `platform ps2-mouse` | un dispositivo di piattaforma |
| `i2c <id>` | `i2c PNP0C50` | un dispositivo su un bus I²C, con l'id ACPI che il firmware gli dà |

Un manifesto senza regole è valido, ma il driver non verrà mai scelto
automaticamente (`justtool pack` lo segnala).

## Scrivere un driver

Un driver è un crate Rust `no_std` nella cartella `system/drivers/<nome>/`,
che usa la libreria `justdrv`. Il `Makefile` trova da solo ogni cartella
lì dentro, la compila, ne fa un pacchetto e lo mette nel magazzino
dell'immagine (e nel pacchetto di avvio se il manifesto dice `boot = yes`).

```
system/drivers/esempio/
├── Cargo.toml
├── build.rs
├── driver.manifest
└── src/main.rs
```

`Cargo.toml`:

```toml
[package]
name = "esempio"
description = "justOS driver: esempio"
version = "1.0.0"
edition.workspace = true
publish.workspace = true
authors.workspace = true

[[bin]]
name = "esempio"
path = "src/main.rs"
test = false
bench = false

[dependencies]
justdrv.workspace = true

[lints]
workspace = true
```

`build.rs` (uguale per tutti i driver: un'immagine indipendente dalla
posizione, con il punto d'ingresso `just_driver_entry`):

```rust
fn main() {
    println!("cargo:rustc-link-arg-bins=-e");
    println!("cargo:rustc-link-arg-bins=just_driver_entry");
    println!("cargo:rustc-link-arg-bins=--strip-all");
    println!("cargo:rustc-link-arg-bins=-z");
    println!("cargo:rustc-link-arg-bins=max-page-size=4096");
}
```

`src/main.rs`:

```rust
#![no_std]
#![no_main]

use justdrv::{DeviceInfo, IrqLock, Mmio, Pci, Status, E_NODEV, OK};
use core::ffi::c_void;

justdrv::driver! {
    name: "esempio",
    version: "1.0.0",
    probe: probe,
    remove: remove,      // facoltativo: senza, il driver non si può scaricare
}

/// I registri del dispositivo, finché il driver lo gestisce.
static REGS: IrqLock<Option<Mmio>> = IrqLock::new(None);

/// Chiamata per ogni dispositivo che il manifesto ha scelto.
fn probe(dev: &DeviceInfo) -> Status {
    let bar = dev.resources[0];
    let Some(regs) = Mmio::map(bar.base, bar.size as usize) else {
        return E_NODEV; // il kernel prova il candidato successivo
    };
    Pci(dev.id).enable(false, true, true); // memoria e bus master
    let version = regs.read32(0);
    *REGS.lock() = Some(regs);
    let status = justdrv::irq_attach(dev.id, dev.irq, irq, core::ptr::null_mut());
    if status != OK {
        return status;
    }
    justdrv::info!("versione {version:#x}, IRQ {}", dev.irq);
    OK
}

unsafe extern "C" fn irq(_ctx: *mut c_void) {
    if let Some(regs) = REGS.lock().as_ref() {
        regs.write32(4, 1); // per esempio: conferma l'interruzione
    }
}

fn remove(device: u32) {
    justdrv::irq_detach(device, 0);
    REGS.lock().take();
}
```

I driver in `system/drivers/` sono esempi completi, dal più semplice,
`ps2kbd`, a `nvme`.

### Cosa offre il kernel

Un modulo non vede il kernel: riceve solo una tabella di funzioni
(`KernelApi`, in `system/libs/justdk/src/abi.rs`), che `justdrv` avvolge in
funzioni sicure:

| Servizio | In `justdrv` |
|---|---|
| giornale | `info!`, `warn!`, `error!`, `debug!` (il prefisso col nome del driver è automatico) |
| memoria | allocatore globale: `alloc::vec::Vec`, `Box`, `String` funzionano |
| registri | `Mmio` (memoria del dispositivo, mappata non in cache), `port::inb/outb/...`, `Regs` (la stessa interfaccia per porte e memoria, per i dispositivi che hanno entrambe) |
| DMA | `Dma`: memoria fisicamente contigua, sotto i 4 GiB, con il suo indirizzo fisico |
| PCI | `Pci`: spazio di configurazione, bus master, `find_capability` |
| interruzioni | `irq_attach`, `irq_detach` per la linea classica; `irq_attach_msi` per MSI-X o MSI; `irq_attach_any` prova MSI e ripiega sulla linea |
| attese | `Event`: un thread aspetta (con un limite di tempo) che un altro thread o un gestore di interruzione lo svegli |
| dispositivi figli | `device_add`, `device_remove` (per i driver di bus, come quelli USB) |
| tempo e thread | `time_ms`, `sleep_ms`, `yield_now`, `wait_until`, `spawn` |
| sincronizzazione | `IrqLock` (spinlock con interruzioni spente), `Mutex` |
| dischi | `block_register` con un `BlockDesc` (lettura, scrittura, flush) |
| input | `input_event` (tasti come usage HID, movimenti, pulsanti) |
| rete | `net_register` con un `NetDesc`, `net_receive` per i frame in arrivo |
| Bluetooth | `hci_register` con un `HciDesc` (la funzione che manda comandi e dati ACL al controller), `hci_receive` per gli eventi e i dati in arrivo (vedi [Bluetooth](#bluetooth)) |
| firmware | `firmware(nome)`: un file di `sys:/system/firmware/` (per i chip che lo vogliono caricato all'avvio) |
| Wi-Fi | `wifi_register` con un `WifiDesc` (indirizzo MAC, canali, invio di un frame 802.11, cambio di canale, `set_link` per la rete a cui la stazione si è associata), `wifi_receive` per i frame in arrivo con canale e potenza del segnale. La scheda manda e riceve frame 802.11 grezzi: ricerca delle reti, autenticazione, WPA2/WPA3 e cifratura li fa il kernel (`justwifi`), non il driver |
| suono | `audio_register` con un `AudioDesc` (scrittura di campioni a 16 bit, svuotamento); `audio_queued` dice al kernel quanti campioni la scheda ha ancora da suonare; `audio_state` dice che un'uscita è secondaria (un monitor: suona da sola solo se non c'è altro) o scollegata (non viene proposta); `pcm::PcmRing` gestisce il buffer circolare che quasi ogni scheda audio legge in loop |
| registrazione | `capture_register` con un `CaptureDesc` (accensione e spegnimento dell'ingresso, lettura di campioni a 16 bit); `pcm::CaptureRing` gestisce il buffer circolare in cui la scheda scrive (vedi sotto) |
| schermo | `display_register` con un `DisplayDesc` (modi, cambio di modo, aggiornamento di un rettangolo); `map_framebuffer` mappa la memoria video in write-combining; `display_heads` e `display_changed` per più monitor (vedi sotto) |
| tabelle ACPI | `acpi_table(firma)`: la prima tabella ACPI con quella firma, già controllata, intestazione compresa (`amdgpu` ci cerca il BIOS video, tabella `VFCT`) |
| sospensione | `power_hooks`: come il dispositivo si ferma prima della sospensione e riparte al risveglio (vedi sotto) |

Il driver dichiara la versione dell'ABI per cui è compilato
(`ABI_VERSION`, oggi 2). Il kernel rifiuta i pacchetti di un'ABI diversa
invece di caricarli e rischiare un errore. L'ABI 2 ha aggiunto MSI, gli
eventi e i dispositivi figli; i servizi nuovi si aggiungono in fondo alla
tabella, quindi un driver compilato per l'ABI 2 funziona anche con un
kernel più recente della stessa ABI (non il contrario: i driver audio e
video della versione 0.4 chiedono un kernel 0.4). Gli ultimi servizi
aggiunti sono `audio_queued`, con cui il mixer del kernel sa quanto suono è
ancora nella scheda e dà ai programmi un orologio preciso (la latenza che
PulseAudio riporta; un driver che non lo chiama funziona lo stesso, e il
kernel stima la coda dal tempo), e `capture_register`, in fondo alla
tabella: i driver di prima, che non lo conoscono, funzionano come prima;
un driver che lo usa chiede un kernel che lo ha (`justdrv` controlla la
lunghezza della tabella). Con `audio_state(uscita, stato)` un driver dice
che un'uscita è di riserva (`AUDIO_SECONDARY`: il suono ci va da solo
soltanto se non c'è altro, o se l'utente la sceglie) o che ora non c'è
niente attaccato (`AUDIO_UNPLUGGED`: non è elencata e il suono passa a
un'altra); vale per le uscite sui monitor.

### Registrazione

Un driver audio con un ingresso (microfono, linea) lo registra con
`capture_register` e un `CaptureDesc`: la frequenza e i canali in cui
registra, `capture(ctx, on)` per accendere e spegnere l'ingresso e
`read(ctx, campioni, frame)`, che copia i frame arrivati (interi a 16 bit,
interlacciati) e ne dice il numero, aspettando al più qualche decina di
millisecondi. Il kernel accende l'ingresso solo quando qualcuno registra
dal microfono e lo spegne quando nessuno lo fa più: un thread del kernel
(`capture`) legge 10 ms alla volta, converte in stereo, applica il volume
d'ingresso e passa il suono a ogni registrazione alla sua frequenza
(`dev/capture`). Senza ingresso le registrazioni ricevono silenzio al
ritmo dell'orologio, a 48 kHz, come la riproduzione senza scheda.

`pcm::CaptureRing` è il gemello di `PcmRing`: un buffer DMA in periodi che
la scheda riempie in loop; l'interruzione di fine periodo chiama
`progress.signal()` e `read` copia da dove il lettore era arrivato fino a
dove è la scheda. Chi resta indietro di più di tre quarti del buffer
salta a mezzo buffer dalla scheda (perde il suono vecchio invece di
leggere dati sovrascritti). Anche lui ha `pause` e `unpause` per la
sospensione.

Il driver `hda` cerca nel codec un convertitore d'ingresso (ADC)
con un percorso, attraverso mixer e selettori, fino a un pin d'ingresso:
prima un microfono, poi un ingresso di linea, poi qualunque pin che sa
ricevere. Accende il pin (con la polarizzazione per i microfoni, quando
c'è), toglie il muto e mette il guadagno a 0 dB lungo il percorso, e usa
il primo stream d'ingresso del controller a 48 kHz, 16 bit, stereo. In
QEMU lo provano `hda-duplex` e `hda-micro`, che hanno un ingresso;
`hda-output` no, e la scheda resta solo d'uscita.

Dalla 1.3.0 `hda` suona anche dai monitor HDMI e DisplayPort
(`src/hdmi.rs`). Il codec della scheda grafica ha un pin per presa e dice,
quando il driver video gliel'ha scritto, che monitor c'è e se ha
altoparlanti (l'ELD). Il driver guarda i pin ogni secondo: al primo monitor
che suona aggiunge un'uscita di riserva con uno stream suo, e più monitor
suonano insieme. Gestisce i codec di Intel (che compaiono solo quando
`intelgpu` ha acceso il blocco audio), il controller separato di Broadwell,
quelli di AMD (che non guardano la cache del processore: il driver la
svuota) e di NVIDIA. Il codec HDMI finto è `tools/qemu/hda-hdmi.c`, provato
da `scripts/test-audio.sh` con `hda-monitor` e `hda-both`: ha un solo
monitor e risponde come il codec di Skylake; le parti di AMD, NVIDIA e
Broadwell le provano soltanto i test del driver o niente. Mai provato su
una scheda vera.

La metà che sta nella scheda grafica la scrivono `intelgpu` (dalla 0.6.0),
`amdgpu` (dalla 0.10.0, `src/audio.rs`) e `nvgpu` (dalla 0.4.0, in
`src/sor.rs`), solo per i monitor che accendono loro: con l'immagine
lasciata dal firmware il suono del monitor non c'è finché non si cambia
misura o disposizione. `nvgpu` fa anche comparire la funzione audio delle
schede che il firmware lascia nascosta, e quando non tutte le uscite della
scheda portano il suono le tiene per i monitor con gli altoparlanti.

Il kernel converte ogni suono al formato dell'uscita (frequenza, canali) e
applica il volume da sé: un driver audio dichiara un solo formato e lascia
il guadagno dell'hardware fisso. Un driver video descrive il framebuffer
di ogni modo; se il dispositivo non legge da solo la memoria che justOS
disegna (virtio-gpu, VMware SVGA), fornisce anche `flush`, che il kernel
chiama per ogni rettangolo cambiato.

### Più monitor

Un driver video con più uscite si registra come sempre con
`display_register` (un monitor, quello dell'uscita 0: i driver che non
sanno altro restano così) e poi dichiara le uscite:

```rust
justdrv::display_heads(n as u32, ctx, outputs, set_heads);
```

- `outputs(ctx, out, max) -> usize` scrive un `DisplayOutput` per uscita
  (`width` e `height` preferiti dal monitor, `flags` con `OUTPUT_CONNECTED`
  se ce n'è uno collegato) e dice quante sono;
- `set_heads(ctx, size, heads, count, fb) -> Status` prepara un solo
  framebuffer di `size` e lo divide fra le uscite: ogni `DisplayHead` dice
  quale uscita (`output`) mostra quale rettangolo (`x`, `y`, `width`,
  `height`). Le uscite che non sono nella lista si spengono. Il kernel
  passa sempre monitor della stessa misura, in fila con `y = 0` o tutti a
  `0,0` (*Duplica*); `flush` riceve rettangoli dell'intero framebuffer;
- `display_changed(n)` avvisa che un monitor è stato collegato o staccato.
  Il kernel non richiama il driver da lì: è la scrivania, dal suo thread,
  a rileggere le uscite e a chiedere di nuovo `set_heads`.

`display_heads` e `display_changed` sono in fondo alla `KernelApi`
(l'ABI resta la 2): un driver che le usa chiede un kernel che le abbia, e
`justdrv::init` lo rifiuta su uno più vecchio, come per gli altri servizi
aggiunti. `virtiogpu` 1.2 le implementa: `GET_DISPLAY_INFO` per le uscite,
una risorsa larga quanto tutti i monitor e un `SET_SCANOUT` per ognuno, e
un thread che legge `events_read` due volte al secondo per
`VIRTIO_GPU_EVENT_DISPLAY`. La linea di interruzione del dispositivo è
spenta (bit *interrupt disable* del registro di comando PCI): l'evento
alza l'interruzione di configurazione, e una linea che nessuno conferma
tiene il processore nelle interruzioni.
`make test-display` ha il caso `virtio2`: due monitor, prima duplicati, poi
affiancati con `display mirror off`, il principale a 1280x720 e l'altro ai
1024x768 che chiede, ognuno con la sua parte dello schermo; `virtio2-size`
porta poi il secondo a 1280x720 con `display size 1`. Il kernel chiede ai
driver teste di misure diverse (`DisplayHead` ha già larghezza e altezza
per ognuna); se un driver le rifiuta, le rimette tutte alla risoluzione del
principale. Anche `intelgpu` le accetta: ogni pipe accesa dal firmware ha
la sua misura.

`intelgpu` accende i monitor da solo, da Broadwell a Lunar Lake: legge gli
EDID (GMBUS per HDMI, canale AUX per DisplayPort), avvia i PLL, addestra il
collegamento DisplayPort, divide il buffer fra le pipe, scala l'immagine
quando il desktop non ha la misura del monitor e guarda una volta al secondo
che cosa è attaccato. I monitor accesi dal firmware tengono il loro modo
finché basta. Il desktop è un framebuffer in memoria, mappato in una finestra
di 96 MiB della GTT globale sotto gli indirizzi del motore di rendering, e
ogni piano ne mostra il suo rettangolo (`PLANE_OFFSET`); tornando alla
disposizione dell'avvio, i registri tornano come li aveva lasciati il
firmware. Su Apollo/Gemini Lake usa solo le pipe accese dal firmware
(scalate).

Broadwell (`src/bdw.rs`) ha le porte e i transcoder di Skylake, ma piani,
scalatore, soglie della memoria, PLL e canali AUX di prima. Il driver usa le
porte B, C e D che la scheda dice di avere, fino a tre monitor; resta fuori
la VGA. È scritto dalle fonti di Linux e provato solo su un modello dentro
i test del driver: QEMU non ha uno schermo Broadwell, nemmeno il nostro.

La frequenza interna del motore video (`src/cdclk.rs`) limita i pixel al
secondo di ogni monitor, e il firmware la lascia bassa: per un 4K a 60 Hz il
driver la alza, fino al massimo del chip. Per farlo spegne e riaccende i
monitor; non lo fa se è acceso il pannello del portatile, che non sa
riaccendere (tranne su Alder Lake-P, dove cambia a schermi accesi): lì il
limite resta la frequenza del firmware. Provato solo sul modello dei test.

Le porte Type-C dei portatili Ice Lake (PHY MG), Tiger Lake e Alder/Raptor
Lake-P (PHY Dekel) sono in `typec.rs`: monitor USB-C (DisplayPort sulle 2 o 4
linee che la presa gli lascia) e prese HDMI o DisplayPort collegate a quei
PHY. Il driver prende il PHY alla parte USB quando arriva il monitor e lo
restituisce quando se ne va; usa solo le porte che la tabella del firmware
(VBT) elenca. Su Tiger Lake chiede al firmware di non addormentare il blocco
Type-C, che consuma un po' di più. Scritto dal driver i915 di Linux e provato
solo sul modello dentro i test del driver: QEMU non ha queste porte, e
nessun chip vero l'ha eseguito.

Meteor Lake e Arrow Lake (dalla 0.8.0) hanno PHY e PLL nuovi: `cx0.rs` parla
col PHY a messaggi (C10 sulle prese fisse, C20 su quelle Type-C) e gli dà la
tabella di ogni frequenza; `demand.rs` dice al chip quanta banda e quanta
tensione servono ai monitor accesi, prima di accenderli e dopo averli spenti.
Suono, hub e 4K a 60 Hz come sugli altri. Scritto da i915 e provato solo sul
modello dentro i test (`src/cx0_fake.rs`): nemmeno QEMU ha questo schermo.

Lunar Lake (Core Ultra 200V, dalla 0.10.0) usa gli stessi PHY, ma sposta alcuni
registri, accende a parte il blocco Type-C e ricava la frequenza della memoria
del motore video dal PLL. Il driver sceglie solo le quattro frequenze interne
che tengono fisso quel rapporto, le sole che la fonte usata (Linux 6.8) copre.
Solo i monitor: il motore di rendering (Xe2) non parte. Provato solo sul
modello dentro i test.

Il motore di rendering di Meteor e Arrow Lake (dalla 0.9.0) prende lavoro dal GuC, un
microcontrollore con un firmware di Intel (`/system/firmware/i915`, file non
modificato, licenza accanto). `src/guc.rs` lo carica, gli descrive il motore e
ci parla con due anelli di messaggi; `src/micro.rs` gli dà la memoria nella
GTT globale. Se un batch si blocca, o il GuC smette di rispondere, il driver
azzera GuC e motore e riparte. Provato solo contro un GuC finto dentro i test
(`src/guc_fake.rs`), che controlla ogni messaggio ma non è il firmware vero.
Limiti noti:

- le frequenze le decide il chip: il driver non le alza e non le abbassa;
- la 0.8.0 scriveva la GTT globale dalla finestra PCI, cosa che su Meteor Lake
  può bloccare la macchina. Ora, se il BIOS lo permette, la scrive dove sta
  in memoria. Linux per lo stesso motivo la aggiorna anche col motore di
  copia, che qui non c'è: resta un rischio, da verificare su un computer vero;
- solo il motore di rendering: niente copia, calcolo separato o video.

Il suono sui monitor (`src/audio.rs`): quando accende un monitor che ha
altoparlanti, o ne trova uno acceso dal firmware, il driver dà al codec la
sua descrizione, imposta gli orologi del suono e apre il canale; `hda` fa il
resto. Se serve alza la frequenza interna, ma non spegne per questo
l'immagine del firmware. Resta muto un monitor HDMI che non sa dire se
accetta tutti i livelli di colore, perché il driver lo pilota come DVI (lo
scrive nel registro). Provato solo sul modello dei test.

Più monitor su una presa DisplayPort (MST, `src/hub.rs`): un hub, un dock o
una fila di monitor collegati uno all'altro. Il driver chiede all'hub chi c'è
(anche dietro altri hub), dà a ogni monitor una pipe e una parte del
collegamento, e la divide in modo che tutti si accendano: se due 4K non ci
stanno, scendono di misura. Segue i monitor che arrivano e se ne vanno
dall'hub; col suono, `hda` (dalla 1.4.0) distingue i monitor dello stesso
pin. Con un monitor solo l'hub resta un collegamento normale. Prima di Tiger
Lake le porte A ed E non lo sanno fare, e i monitor sono al massimo tre o
quattro in tutto, quante sono le pipe. I messaggi sono in `src/mst.rs`,
provati contro un hub finto (`src/mst_fake.rs`) che ne controlla ogni byte:
mai contro uno vero, e QEMU non ne ha.

`amdgpu` (dalla 0.11.0, `src/hub.rs`) fa lo stesso su tutte le schede di cui
accende i monitor, con gli stessi messaggi: fino a quattro monitor per presa,
ognuno col suo suono. `nvgpu` (dalla 0.5.0, `src/hub.rs`) pure, da Kepler ad
Ampere: non su Volta (i registri non sono in nessuna fonte pubblica) e non
sulle schede il cui BIOS dice di non saperlo fare. Anche questi sono provati
solo contro l'hub finto.

Non fa: i monitor dietro Thunderbolt o USB4, la VGA di Broadwell, i pannelli interni che il firmware ha lasciato spenti, la sospensione con monitor accesi da lui.

Il modello in `tools/qemu/inteldisp.c` (lo stesso QEMU di
`scripts/test-drivers.sh`) fa vedere un'immagine solo se orologi, porta,
transcodificatore, piano e buffer tornano, e segnala gli ordini sbagliati:
i casi `intel-skl` e `intel-rkl` di `scripts/test-display.sh` accendono
senza firmware un monitor HDMI e uno DisplayPort, li affiancano, staccano e
riattaccano il secondo. I test del driver fanno lo stesso con registri finti
per tutte le generazioni. Modello, test e driver vengono dalle stesse fonti
(i915 di Linux, MIT): **non è mai stato provato su un computer vero**.

### Più dispositivi, interruzioni e polling

Un driver può gestire più dispositivi uguali (due schede di rete, due
controller USB): `probe` viene chiamata per ognuno e lo stato va tenuto per
dispositivo, non in variabili globali. Il modo più semplice è un `Box`
lasciato vivo con `Box::leak` e passato come `ctx` alle interruzioni e ai
thread.

Le linee di interruzione classiche sono spesso condivise: un gestore deve
controllare prima di tutto se l'interruzione è del suo dispositivo e
tornare subito se non lo è, ma deve sempre confermare quelle del suo
dispositivo, anche se non gli servono. Una linea lasciata alta blocca
anche tutti gli altri dispositivi collegati. I driver inclusi tengono
anche un thread di polling come rete di sicurezza, perché su alcune schede
madri le interruzioni arrivano instradate male.

### Sospensione

Durante la sospensione in RAM (S3) la memoria resta alimentata, i
dispositivi no: al risveglio ogni registro è tornato al valore di reset.
In s2idle la corrente resta, ma i dispositivi si fermano allo stesso
modo: gli stessi hook servono a entrambe.
Un driver dice come il suo dispositivo si ferma e riparte, in `probe`:

```rust
justdrv::power_hooks(dev.id, ctx, Some(suspend), resume);

unsafe extern "C" fn suspend(ctx: *mut c_void) -> Status { /* ... */ OK }
unsafe extern "C" fn resume(ctx: *mut c_void) -> Status { /* ... */ OK }
```

- `suspend` (facoltativa) ferma il dispositivo: finisce o abbandona quello
  che stava facendo e non fa più DMA. Un errore tiene sveglia la macchina
  (i dispositivi già fermati ripartono).
- `resume` lo rimette come lo aveva lasciato `probe`. Il kernel ha già
  ripristinato la configurazione PCI (BAR, registro di comando, MSI e
  MSI-X).

Il kernel ferma i dispositivi dai figli ai genitori e li fa ripartire nel
verso opposto. Da prima di `suspend` a dopo `resume` trattiene l'I/O
diretto al dispositivo: i trasferimenti dei dischi aspettano, i frame di
rete in uscita si scartano, il suono aspetta. Un dispositivo con un driver
ma senza hook impedisce la sospensione: `suspend check` dice quale. I
dispositivi aggiunti da un driver (quelli USB) sono affare del genitore.

Le regole, imparate scrivendo gli hook dei driver inclusi:

- **mai aspettare tenendo un `IrqLock`**: con le interruzioni spente il
  tempo non avanza, quindi `wait_until` e `sleep_ms` non tornano più. Il
  reset del chip (che aspetta) va fatto fuori dal lock, la
  riconfigurazione (che scrive solo registri) dentro;
- le schede di rete tengono un `paused: AtomicBool`: mentre è vero,
  l'interruzione e la ricezione tornano subito e `send` risponde `E_IO`.
  `suspend` lo alza, prende e lascia il lock (così nessuno è a metà di un
  invio), maschera le interruzioni e ferma le unità; `resume` resetta,
  riconfigura (anelli vuoti, MAC, filtri) e lo abbassa;
- l'audio usa `PcmRing::pause` e `PcmRing::unpause` (e
  `CaptureRing::pause` e `unpause` per l'ingresso): chi scrive campioni
  aspetta invece di trovare il buffer fermo, chi registra riceve meno
  suono;
- un lettore SD rilegge la scheda al risveglio e la confronta (CID e
  indirizzamento) con quella di prima: se è un'altra, o non c'è più, la
  toglie come se fosse stata estratta;
- uno schermo rimette il modo che aveva. Se era ancora quello scelto dal
  firmware all'avvio, il kernel chiede al driver lo stesso modo al
  risveglio (il BIOS di QEMU rimette la scheda in modo testo).

Con `SLEEP=1`, `make test-drivers` e `make test-audio` sospendono la
macchina prima di ogni prova; `make test-display` ha i casi `*-sleep`,
`make test-acpi` i casi `sleep-pc`, `sleep-q35` e `sleep-uefi`.

## Driver USB

I driver USB sono di due tipi.

**Driver di controller** (`xhci`, `ehci`, `uhci`, `ohci`): parlano con il
controller e implementano il trait `justusb::Host`. Il trait chiede le
operazioni proprie del controller: stato, reset e indirizzo delle porte,
trasferimenti di controllo, bulk e interrupt, e la configurazione degli
endpoint. Il resto lo fa la libreria `justusb`, uguale per tutti:

- controlla le porte ogni 250 ms e a ogni cambiamento segnalato dal
  controller;
- enumera i dispositivi nuovi: indirizzo, descrittori, nomi, configurazione;
- gestisce gli hub USB 2 e USB 3, anche uno dentro l'altro;
- aggiunge al kernel ogni interfaccia come dispositivo `usb`, e la toglie
  quando il dispositivo viene scollegato.

EHCI gestisce i dispositivi ad alta velocità (480 Mbit/s). Quelli più lenti collegati
direttamente a una sua porta passano ai controller compagni UHCI o OHCI;
quelli dietro un hub USB 2 usano le transazioni split dell'hub.

**Driver di classe** (`usbhid`, `usbstorage`): vengono scelti con le
regole `usb` e `usb-class`. In `DeviceInfo::interface` ricevono un
puntatore a `UsbInterface`, che contiene:

- il descrittore di configurazione completo;
- le funzioni per i trasferimenti: `control`, `transfer`, `poll_start`
  (un report periodico da un endpoint interrupt), `poll_stop` e
  `clear_halt`.

Non sanno su quale controller si trovano. Le funzioni per leggere i
descrittori sono in `justdrv::usb`.

Per la sospensione un driver di controller dichiara `const SLEEPS: bool =
true` e implementa `Host::stop` (il controller si ferma) e `Host::restart`
(reset e avvio come all'inizio, senza dispositivi). `justusb` fa il resto:
prima della sospensione toglie tutti i dispositivi collegati, al risveglio
li trova di nuovo e li enumera, e i driver di classe ripartono con `probe`.

### Webcam (UVC) e trasferimenti isocroni

Le webcam USB sono di classe video (`0E`) e mandano le immagini con
trasferimenti **isocroni**: a ogni intervallo un pacchetto, senza
ripetizioni. Per questo `UsbInterface` ha in fondo due funzioni:

- `set_alternate(ctx, interfaccia, alternativa)`: sceglie un'impostazione
  alternativa dell'interfaccia. `justusb` chiede al controller di togliere
  gli endpoint della vecchia e mettere quelli della nuova
  (`Host::set_alternate`), poi manda `SET_INTERFACE`. L'alternativa 0 non
  ha endpoint: la webcam spenta non occupa banda.
- `iso_start(ctx, endpoint, callback, contesto)`: come `poll_start`, ma
  sull'endpoint isocrono; il callback riceve ogni pacchetto arrivato.
  `poll_stop` lo ferma.

Per ora solo `xhci` le implementa (gli altri controller rispondono
`E_UNSUPPORTED`). Prepara un anello di TD isocroni (un TRB Isoch per la
prima pagina, TRB Normal per le altre, mai oltre un confine di 64 KiB),
con la dimensione per intervallo presa dal descrittore compagno SuperSpeed
o da `mps × (burst+1) × (mult+1)`; ogni TD finito viene consegnato e
rimesso in coda, quelli saltati (underrun, overrun, servizio mancato)
vengono rimessi in coda senza dati.

Il driver `uvc` (regola `usb-class 0E:02`) legge con `justdk::uvc` i
descrittori dello streaming (formati YUY2, NV12 e MJPEG, con le loro
misure), sceglie la misura più vicina a 640×480 (prima YUY2, poi MJPEG,
poi NV12), negozia con PROBE e COMMIT e prende l'alternativa più piccola
che basta per il pacchetto massimo. Dai pacchetti toglie l'intestazione
UVC e ricompone le immagini seguendo il bit FID ed EOF.

Le webcam si registrano con `camera_register(dispositivo, &CameraDesc)`:
nome, contesto e due funzioni `start` e `stop`. Il kernel le accende solo
mentre un'app guarda (la Fotocamera) e le spegne dopo 2 secondi che
nessuno guarda. Il driver manda le immagini con `camera_frame(id, formato,
larghezza, altezza, dati)` nel formato della webcam (`CAMERA_RGB32`,
`CAMERA_YUY2`, `CAMERA_NV12`, `CAMERA_MJPEG`); la conversione in pixel la
fa il kernel solo quando un'app chiede l'ultima immagine.

QEMU non ha webcam USB: `make test-cam` (`scripts/test-cam.sh`) ne collega
una emulata con usbredir (`scripts/uvcemu.py`, UVC 1.10, YUY2 160×120,
endpoint isocrono a full speed). Il test la accende con `camera grab 1`
dalla console seriale, che guarda la camera finché arriva un'immagine e ne
stampa misura e colore di quattro punti: le quattro strisce (rosso, verde,
blu, bianco) devono tornare giuste. L'emulatore controlla probe, commit e
alternativa, e vede la camera spegnersi quando nessuno la guarda più.

Alcune webcam non usano un endpoint isocrono ma uno bulk sull'alternativa
0: partono appena il formato è confermato (commit), un thread di `uvc`
legge un payload per trasferimento, e si fermano quando il driver toglie
l'halt all'endpoint. `make test-cam` prova anche questo caso: la seconda
passata (`scripts/test-cam.sh IMMAGINE mjpeg-bulk`) usa una webcam che
manda Motion JPEG su bulk, con immagini JPEG che l'emulatore codifica da
sé, e i colori passano dal decodificatore JPEG del kernel.

#### La webcam per i programmi Linux e Windows (V4L2)

Ogni camera è anche `/dev/video0`, `/dev/video1`... (carattere 81:N, con
il nome in `/sys/class/video4linux/videoN/name`), come la mostra il V4L2 di
Linux (`system/kernel/src/linux/v4l2.rs`). Offre YUYV, YU12, RGB24 e BGR24
alla misura della camera e a 1280×720, 640×480, 352×288 e 320×240
(l'immagine viene scalata), a 30 immagini al secondo. Le immagini arrivano
con i buffer mappati (`REQBUFS`, `QUERYBUF`, `mmap`, `QBUF`, `STREAMON`,
`poll`, `DQBUF`) o con `read()`: così le usano i programmi Linux
(Cheese, OBS, Firefox con WebRTC) e i programmi Windows attraverso il filtro
di cattura DirectShow di Wine (`qcap`, che legge BGR24 con `read()`).
Aprire la camera chiede il permesso «Fotocamera» al programma
(`linux.<programma>`); la camera resta accesa finché il programma la legge.

`scripts/test-cam.sh IMMAGINE v4l2` (terza passata di `make test-cam`)
compila `scripts/linux/v4l2-test.c` e lo esegue due volte: prima senza
permesso (l'apertura fallisce con `EACCES`), poi con il permesso: cinque
immagini YUYV dai buffer mappati e una BGR24 320×240 con `read()`, e in
entrambe le quattro strisce devono tornare giuste. Alla fine la webcam
viene staccata mentre un programma la legge: `DQBUF` deve dare `ENODEV` e
`poll` un errore, invece di aspettare per sempre.

I programmi trovano le webcam elencando `/dev` e leggendo
`/sys/class/video4linux` e `/sys/dev/char/81:N`. Con la stessa webcam
emulata sono stati provati a mano, fuori da `make test-cam`, anche
`v4l2-ctl` (elenco, formati, `--stream-mmap`) e `ffmpeg -f v4l2` (cinque
immagini, e una registrazione MPEG-4) di Ubuntu 24.04. Un browser no.

### Bluetooth

`btusb` è il driver dei controller Bluetooth USB: la classe standard
(E0/01/01, cioè quasi ogni dongle e ogni scheda combinata Wi-Fi +
Bluetooth) più gli identificativi Realtek che non la dichiarano. Fa solo
il trasporto: i comandi HCI vanno con una richiesta di controllo
all'endpoint 0, gli eventi arrivano dall'endpoint interrupt, i dati ACL
dai due bulk. Il resto (HCI, L2CAP, SMP, GATT, i profili HID e A2DP) è nel kernel
(`system/kernel/src/bt`), uguale per tutti i controller.

I chip Realtek partono dal codice della loro ROM e vogliono una patch a
ogni avvio, come fa `btrtl` su Linux: `btusb` legge la versione (Read
Local Version: sottoversione e revisione dicono il chip), sceglie i file
in `sys:/system/firmware/rtl_bt/`, chiede la versione della ROM
(comando 0xFC6D) e la chiave di sicurezza (0xFC61), prende dal file
`RTBTCore` le sottosezioni per quella ROM nell'ordine di priorità,
aggiunge la configurazione e manda tutto con 0xFC20 in pezzi da 252 byte;
poi un reset, e il controller ha la versione nuova. Per l'**RTL8852BU**
(13d3:3571, la metà Bluetooth dell'RTL8852BE) i file sono
`rtl8852bu_fw.bin` e `rtl8852bu_config.bin`, da linux-firmware, con la
loro licenza (`LICENCE.rtlwifi_firmware.txt`: si possono ridistribuire).

I chip **Intel** (8260, 8265, 9260, 9560, AX200, AX201, AX210, AX211,
BE200 e il CNVi dei processori Intel recenti) partono dal loro bootloader
e vogliono il firmware a ogni avvio, come fa `btintel` su Linux. `btusb`
legge la versione (0xFC05: il formato vecchio per i chip fino ad AX200 e AX201,
quello a TLV dall'AX210), sceglie il file `intel/ibt-….sfi` (i nomi che
linux-firmware dà come link sono nel file `LINKS`), lo manda con il
"secure send" (0xFC09) sull'endpoint bulk: prima gli header firmati (RSA,
ECDSA o ibridi), poi il buffer dei comandi in pezzi che finiscono su un
multiplo di 4 byte. Il bootloader conferma con l'evento 0x06 (anche lui
sull'endpoint bulk); un reset Intel (0xFC01) con l'indirizzo di avvio
scritto nel file fa partire il firmware, che lo dice con l'evento 0x02.
Poi le impostazioni del file `.ddc` (0xFC8B). La logica dei file è in
`system/drivers/btusb/src/intel.rs`, provata sul computer di sviluppo;
`make test-bt` prova anche un AX210, un AX201 e un AX200 emulati
(`scripts/test-bt-intel.sh`): l'emulatore confronta ogni header e il
buffer dei comandi con il file. Se un caricamento fallisce, `btusb` riporta
il chip al bootloader con un reset (al più tre volte): il chip torna come
dispositivo nuovo e si ricomincia. Anche questo è provato (`refuse`).

I chip **MediaTek** (MT7921, MT7922, MT7920, MT7902, MT7925: la metà
Bluetooth delle schede Wi-Fi MediaTek) partono senza firmware. `btusb`
legge l'id del chip con la richiesta vendor 0x63, sceglie
`mediatek/BT_RAM_CODE_….bin` e manda ogni sezione del file con i comandi
WMT (0xFC6F), come fa `btmtk` su Linux: prima i 52 byte della mappa della
sezione, poi i dati in pezzi da 250 byte. Le risposte WMT (evento 0xE4)
arrivano solo sull'endpoint di controllo: `btusb` le chiede finché
arrivano. Poi accende il Bluetooth (WMT function control). La logica del
file è in `system/drivers/btusb/src/mtk.rs`; `make test-bt` prova anche un
MT7922 emulato (`scripts/test-bt-mtk.sh`), che confronta ogni sezione con
il file.

I chip **Qualcomm Atheros** (QCA6174 e QCA9377, detti ROME: la metà
Bluetooth delle schede Wi-Fi di `ath10k`; WCN6855 e WCN785x) partono con il
codice della ROM e vogliono una patch e le loro impostazioni. `btusb` li
riconosce dagli id USB della tabella di Linux, legge la versione della ROM
con la richiesta vendor 0x09 e lo stato con la 0x05, poi manda
`qca/rampatch_usb_<rom>.bin` e `qca/nvm_usb_<rom>[…].bin` (il nome della
seconda dipende anche dalla scheda), come fa `btusb` su Linux: l'intestazione
con la richiesta vendor 0x01, il resto in pezzi da 4096 byte sull'endpoint
bulk. Prima della patch controlla che il file sia per la stessa ROM e più
nuovo di quello che il chip ha. I file sono in
`rootfs/system/firmware/qca`, con i collegamenti di linux-firmware in
`LINKS`. La logica è in `system/drivers/btusb/src/qca.rs`; `make test-bt`
prova anche un QCA6174 emulato (`scripts/test-bt-qca.sh`), che confronta
entrambi i file.

Lo stack del kernel tiene un controller alla volta e offre:

- la ricerca: BR/EDR (inquiry con i risultati estesi, i nomi) e LE (scansione
  attiva), insieme;
- l'associazione: Secure Simple Pairing per BR/EDR (Just Works, conferma
  del codice, codice da scrivere sulla tastiera) e SMP per LE (Secure
  Connections con P-256 e AES-CMAC, e il vecchio pairing "legacy"); le
  chiavi restano in `sys:/system/bluetooth.json`;
- HID classico (L2CAP 0x11 e 0x13, il descrittore letto con SDP) e HID
  su GATT (il servizio 0x1812, la mappa dei report, le notifiche): tasti
  e movimenti arrivano come quelli di una tastiera o di un mouse USB;
- l'audio verso cuffie e casse (A2DP 1.3, sorgente): SDP trova il sink
  del dispositivo (e il nostro record, una sorgente A2DP, risponde a chi
  lo cerca); AVDTP sul PSM 25 fa DISCOVER, GET_CAPABILITIES,
  SET_CONFIGURATION, OPEN e apre il canale dei dati, poi START quando c'è
  suono e SUSPEND dopo 3 secondi di silenzio (e risponde, come accettore,
  alle cuffie che configurano lo stream da sole). Il codec è SBC
  (`system/libs/justsbc`, in virgola fissa): 48 kHz se il sink li prende,
  se no 44,1, joint stereo, 16 blocchi, 8 sottobande, allocazione
  loudness, bitpool fino a 51 a 48 kHz e 53 a 44,1 (il massimo del sink, se
  è più basso), i frame in pacchetti RTP grandi quanto l'MTU del canale.
  Le cuffie diventano un'uscita del mixer
  (`audio::register_kernel`) e prendono il suono appena collegate; quando
  si scollegano torna alle casse. L'uscita si sceglie anche a mano in
  *Impostazioni → Suono* o con `output` nella shell;
- i tasti e il volume delle cuffie (AVRCP 1.4, AVCTP sul PSM 23): play,
  pausa, avanti e indietro arrivano come i tasti multimediali; se le cuffie
  hanno il volume assoluto il volume di sistema va a loro
  (SET_ABSOLUTE_VOLUME) invece di scalare i campioni, e quando lo cambiano
  dai loro tasti (la notifica VOLUME_CHANGED) il volume di sistema le segue;
- il microfono delle cuffie (HFP 1.8, noi siamo l'audio gateway): il record
  SDP sul canale RFCOMM 1, RFCOMM sul PSM 3, i comandi AT della service
  level connection (BRSF, CIND, CMER, CHLD; gli altri ricevono OK), poi un link SCO
  (CVSD a 8 kHz, pacchetti HV1-HV3 ed EV3) quando un programma registra:
  `btusb` lo passa sull'interfaccia isocrona del controller (`voice.rs`) e
  le cuffie diventano l'ingresso "Bluetooth headset";
- il controllo di flusso ACL: i pacchetti aspettano in una coda e partono
  quando il controller ha buffer liberi (Number of Completed Packets);
- il ricollegamento: le tastiere BR/EDR associate si ricollegano da sole,
  i dispositivi LE associati vengono cercati all'accensione.

Il servizio `just.bluetooth` lo apre alle app (con il permesso
*Bluetooth*), il comando `bt` alla shell, *Impostazioni → Bluetooth* e il
riquadro del centro di controllo all'utente.

Manca: altri codec (AAC, aptX, mSBC per la voce a 16 kHz), più controller
insieme, più cuffie insieme.

`make test-bt` lo prova senza Bluetooth: `scripts/btemu.py` è un
RTL8852BU finto che QEMU collega al suo xHCI con `usb-redir` (il
protocollo usbredir su un socket; nessun dispositivo del computer passa
alla macchina virtuale). Risponde ai comandi Realtek e controlla che la
patch ricevuta sia quella che le regole di `btrtl` prendono dal file; ha
vicino una tastiera BR/EDR (che si associa scrivendo il codice), un
mouse LE (Secure Connections, con la crittografia calcolata a parte in
Python) e delle cuffie BR/EDR (Just Works, un sink A2DP). La prova associa
tutti e tre, fa scrivere un comando alla tastiera e muovere il mouse; le
cuffie leggono il nostro record SDP, accettano la configurazione SBC,
diventano l'uscita audio e ricevono un tono: l'emulatore controlla ogni
pacchetto RTP e ogni frame SBC (intestazione, lunghezza, CRC, con codice
suo) e che il tono stia nella sottobanda giusta, poi la sospensione nel
silenzio e il ritorno senza uscita quando si scollegano. È un'emulazione scritta dalle
stesse specifiche: il chip vero si conferma solo sul computer vero.

## Schermi touch USB

Gli schermi touch USB sono dispositivi HID con la pagina digitizer: `usbhid`
li legge con `justdk::hid` (id dei report, più dita, numero di contatti) e
fa del primo dito il puntatore assoluto con il tasto sinistro premuto. QEMU
non ne ha uno: `make test-touch` (`scripts/test-touch.sh`) collega con
usbredir uno schermo multitouch emulato (`scripts/touchemu.py`, descritto
come li vuole Windows). Il dito resta giù 40 secondi, un secondo dito si
aggiunge per 10; il comando `pointer` della console seriale deve dare la
posizione giusta con il tasto premuto, poi il tasto rilasciato.

## Rete via USB

`usbnet` porta in rete gli adattatori Ethernet USB, le docking station e i
telefoni che condividono la connessione con il cavo. Parla le tre classi
standard: CDC-ECM (gli adattatori più semplici), CDC-NCM (docking station,
adattatori da 2,5 e 5 Gbit, iPhone e Android recenti: più frame in un solo
trasferimento, i blocchi NTB16 con la loro tabella) e RNDIS (i telefoni
Android e molti router 4G). Trova l'interfaccia dati con il descrittore
Union, sceglie l'alternativa con i due endpoint bulk, legge il MAC (dalla
stringa del descrittore Ethernet, o con la query RNDIS) e registra
l'interfaccia di rete: DHCP, DNS e tutto il resto sono quelli del kernel.

Gli adattatori con un protocollo proprietario sono di `usblan`: Realtek
RTL8152 (100 Mbit), RTL8153/8153B/8153D (1 Gbit), RTL8156/8156B (2,5 Gbit)
e ASIX AX88179/179A/178A/772D. Sono i chip della maggior parte degli
adattatori USB-Ethernet e delle docking station, anche con i marchi di
Lenovo, Dell, HP, Samsung e TP-Link. Il driver accende il chip, legge il
MAC, segue il cavo (staccandolo e riattaccandolo il DHCP riparte) e
impacchetta i frame come vuole ciascuna famiglia. Restano fuori RTL8157 e
RTL8159 (5 e 10 Gbit), il cui PHY vuole un firmware: il driver lo scrive
nel registro e li lascia. Se il dispositivo si presenta con una
configurazione CDC, `usblan` lo cede a `usbnet`.

`make test-usbnet` (`scripts/test-usbnet.sh`) prova le tre classi senza
altre schede di rete: RNDIS con l'`usb-net` di QEMU sulla rete utente (DHCP
e un file scaricato da un server HTTP su questo computer), ECM e NCM con un
adattatore emulato via usbredir (`scripts/netemu.py`) che ha dietro una
piccola rete sua: dà l'indirizzo con DHCP, risponde ad ARP e ai ping, e
controlla ogni blocco NCM che riceve. Gli stessi controlli girano su un
RTL8152, un RTL8153, un RTL8156 e un AX88179 emulati
(`scripts/usblanemu.py`): l'emulatore è scritto dalle stesse fonti del
driver, quindi prova la coerenza del protocollo, non il chip.

## Schede di rete cablate

I driver delle schede PCI più recenti usano `libs/justnic`: il driver scrive
solo ciò che è proprio del chip (avvio, arresto, code, interruzioni) con il
tratto `Chip`, e la libreria fa il resto: i buffer, la negoziazione con il PHY
(`mii`), il cavo staccato e riattaccato, il riavvio di una scheda che smette
di trasmettere, la sospensione e il risveglio.

## Schede audio USB

`usbaudio` fa suonare cuffie, casse, DAC e schede audio USB, e registra dai
loro microfoni. Parla la classe audio 1 (dispositivi full speed, a 48 o
44,1 kHz) e la classe 2 (high speed: cuffie con DAC, schede da studio),
con campioni da 16, 24 e 32 bit. Legge i descrittori della funzione: le
alternative dell'interfaccia di streaming con il loro formato e le
frequenze (nel descrittore per la classe 1, con la richiesta RANGE al
generatore di clock per la classe 2, anche dietro un selettore o un
moltiplicatore), sceglie la frequenza (48 kHz se c'è), l'alternativa
(stereo e 16 bit se ci sono), porta il volume a 0 dB e toglie il muto
dalla feature unit, e registra un'uscita o un ingresso audio del kernel:
il mixer, la conversione di frequenza e canali e il volume sono quelli del
sistema. Un dispositivo USB appena collegato diventa l'uscita (o il
microfono) in uso.

I campioni viaggiano su endpoint isocroni. Per l'uscita l'`xhci` ha ora
anche gli endpoint isocroni OUT (`iso_out_start` in `justusb`): a ogni TD
completato chiede al driver i byte del pacchetto successivo, e il driver
li prende dal suo buffer. Quanti frame per pacchetto lo dice il ritmo: in
modalità sincrona o adattiva la frequenza nominale (con il resto in
virgola fissa, 44,1 kHz fa pacchetti da 44 e 45), in modalità asincrona
il valore dell'endpoint di feedback del dispositivo (10.14 o 16.16, come
lo manda). Se il buffer è vuoto il pacchetto parte con silenzio.

`make test-usbaudio` (`scripts/test-usbaudio.sh`) prova le due classi
senza altre schede audio: la classe 1 con l'`usb-audio` di QEMU, che
registra in un file WAV quello che riceve (un tono di 440 Hz per 2 s deve
uscire a 440 Hz e durare 2 s), e la classe 2 con una cuffia emulata via
usbredir (`scripts/uacemu.py`): high speed, uscita asincrona che suona a
48,1 frame per millisecondo, selettore di clock, volume da portare a 0 dB
e un microfono che manda un tono di 1000 Hz. Il driver deve seguire il
feedback (48,10 frame per pacchetto in media), e il comando `mic` della
shell registra il microfono e ne misura la frequenza.

## Touchpad dei portatili (I2C)

Quasi tutti i portatili da Skylake in poi hanno il touchpad (e spesso il
touchscreen) su un bus I²C, non su PS/2 né USB. Il firmware lo descrive in
ACPI: un dispositivo `PNP0C50` («HID over I²C») il cui `_CRS` dice
l'indirizzo, la velocità e il controller (un percorso ACPI), e il cui
`_DSM` dà il registro del descrittore HID. Il thread AML lo legge all'avvio
(`acpi/i2c.rs`, dopo batterie e temperature), accende il dispositivo con
`_PS0` e lega il controller al suo dispositivo: per `_ADR` una funzione
PCI, per id (`INT33C2`, `INT3432`, `AMDI0010`…) un dispositivo di
piattaforma con la sua memoria. `acpi` nel Terminale ne stampa le righe
`i2c`.

- **`i2cdw`** guida il controller DesignWare comune a Intel e AMD
  (`justi2c::dw`): reset LPSS, tempi dal firmware (`SSCN`, `FMCN`) o
  calcolati dal clock, trasferimenti scrittura+lettura con il riavvio,
  senza mai chiedere più byte di quanti ne stiano nella FIFO. Chiede al
  kernel gli schiavi del suo bus (`i2c_bus`, che risponde «occupato» finché
  l'AML non ha finito) e aggiunge ognuno come figlio su `BUS_I2C`, con
  un'interfaccia per i trasferimenti.
  Se il firmware ha lasciato il controller addormentato (D3hot, come su
  alcuni portatili), il kernel lo sveglia prima di chiamare il driver
  (`dev::pci::power_up`, per ogni funzione PCI).
- **`i2chid`** parla il protocollo HID over I²C (`justi2c::hid`): accende,
  resetta, legge il descrittore dei report. Se è un touchpad di precisione
  (contatti con dito, confidenza, X, Y, numero di contatti, tempo di
  scansione) lo mette in modalità touchpad e ne fa i gesti di Windows
  (`justi2c::touch`): tocco = clic, due dita = clic destro, tre = centrale,
  tocco e trascina, doppio tocco, scorrimento con due dita, angolo in basso
  a destra del clickpad = clic destro, palmo ignorato, accelerazione del
  puntatore misurata in millimetri. Tastiere, mouse e touchscreen passano
  dal decodificatore HID di `usbhid`.

Il kernel ha solo il PIC, e il GpioInt del touchpad arriva da un
controller GPIO che justOS non guida ancora: il driver legge il touchpad
ogni 8 ms mentre lo si tocca e ogni 33 ms a riposo, e scarta i report
ripetuti grazie al tempo di scansione. QEMU non ha un controller I²C
DesignWare: le prove (`cargo test -p justi2c`) simulano il controller e un
touchpad con le sue risposte, byte per byte.

`make test-touchpad` (`scripts/test-touchpad.sh`) prova invece il driver
`i2chid` intero dentro il kernel: il driver di prova `i2csim`, che prende
solo il dispositivo `edu` di QEMU (`1234:11e8`, assente dai PC veri),
aggiunge un bus I²C con un touchpad di precisione simulato e gli fa fare
quattro gesti (puntatore, scorrimento verticale e orizzontale, tocco). Non
prova `i2cdw`, l'ACPI né un touchpad vero.

Lo scorrimento con due dita resta sul suo asse se il movimento lungo quello
è almeno il doppio dell'altro. Un tocco seguito da uno scorrimento non
diventa un trascinamento, e l'ultimo dito che si alza dopo uno scorrimento
non muove il puntatore (per 100 ms).

Lo scorrimento orizzontale passa per l'asse `AXIS_HWHEEL` (positivo verso
destra): due dita di lato sul touchpad, l'uso AC Pan dei mouse HID (USB,
I²C e Bluetooth), `REL_HWHEEL` dei dispositivi virtio e il quarto byte
del mouse PS/2 IntelliMouse Explorer (`ps2mouse` 1.2.0). Arriva alle app
come `App::hscroll`, ai client Wayland come asse orizzontale di
`wl_pointer` e ai programmi Windows come `WM_MOUSEHWHEEL`. Delle app di
justOS lo usano il visore di immagini (sposta l'immagine ingrandita, o
passa alla vicina), Foto (foto vicina) e Calendario (mese o settimana
vicini): uno scorrimento vale un passo, per quanto lungo.
`make test-wayland` lo prova con la rotella del mouse PS/2 di QEMU.

## Driver virtio

`justvirtio` è la parte comune ai driver virtio (`virtioblk`, `virtionet`,
`virtioinput`).
Trova l'interfaccia moderna (virtio 1.0, con le capability PCI) o quella
legacy (porte I/O), negozia le funzioni e prepara le code. Offre anche le
interruzioni MSI-X o la linea classica. Un driver virtio nuovo deve solo
descrivere le sue code e i suoi messaggi.

Al risveglio `Virtio::restore` resetta il dispositivo, rinegozia le stesse
funzioni, restituisce ogni coda vuota e rimette i vettori MSI-X; il driver
riempie di nuovo le code e chiama `ready`. Quando le code stanno dietro un
lock che non si può tenere durante il reset, gli stessi passi ci sono
separati: `negotiate`, `requeue` per ogni coda, `reroute`.

`justscsi` è la parte comune ai driver di controller SCSI (`virtioscsi`,
`pvscsi`): trova i dischi e trasforma letture e scritture in comandi. Il
driver implementa solo `Transport`, cioè come si manda un comando al suo
controller, come lo si ferma e come lo si riavvia.

## Hardware supportato

Cosa provare su un PC vero, passo per passo: [hardware-test.md](hardware-test.md)
e, per il Wi-Fi, [wifi-hardware-test.md](wifi-hardware-test.md).

"Provato" vuol dire verificato in QEMU da `make test-drivers` (dischi,
rete, USB, lettori SD), `make test-audio` (il suono registrato da QEMU
deve avere l'altezza e la durata giuste) o `make test-display` (lo schermo
che QEMU mostra deve avere la nuova risoluzione), e a mano per il
collegamento a caldo. Gli altri id elencati nei manifesti sono
chip della stessa famiglia che usano la stessa interfaccia.

"Provato su modello" vuol dire provato su un modello del chip scritto per
justOS, perché QEMU non lo emula: il sorgente è in `tools/qemu/` e
`scripts/build-qemu.sh` costruisce un QEMU che lo contiene. Il modello è
severo: segnala (con `-d guest_errors`, righe che iniziano con il nome del
chip) ciò che il chip vero rifiuterebbe o ignorerebbe, e `make
test-drivers` fallisce se ne compare una. Resta un modello: i dettagli
delle singole revisioni del chip non ci sono.

Il test di rete fallisce anche se un ping impiega 20 ms o più: le risposte
arrivano allora dal thread di polling del driver, cioè le interruzioni
della scheda non funzionano.

| Driver | Hardware | Stato |
|---|---|---|
| `ata` | controller IDE/PATA | provato |
| `ahci` | controller SATA AHCI (qualunque marca, per classe PCI) | provato; trova anche i dischi che il firmware non ha avviato (provato in QEMU) |
| `nvme` | dischi NVMe (per classe PCI) | provato |
| `ufs` | memorie UFS saldate di portatili e tablet economici (per classe PCI) | provato solo in QEMU: due unità con settori da 4 KiB, lettura, scrittura e sospensione, sempre alla velocità lenta del collegamento (QEMU non emula quella alta); mai su un chip vero. L'installazione riesce, ma l'avvio da UFS non è provato: il firmware UEFI di QEMU non lo sa fare |
| `virtioblk` | dischi virtio (interfaccia legacy e moderna) | provato |
| `virtioscsi` | dischi di macchine virtuali dietro un controller virtio SCSI (il predefinito di Proxmox), interfaccia vecchia e moderna | provato: avvio da BIOS e UEFI, più dischi, settori da 4 KiB, un disco da 3 TB, sospensione; non usa i lettori CD né i dischi collegati a macchina accesa |
| `pvscsi` | dischi di macchine virtuali VMware dietro il controller SCSI paravirtuale (`15ad:07c0`) | provato solo in QEMU, mai in VMware: avvio da BIOS, più dischi, settori da 4 KiB, un disco da 3 TB, sospensione. Avvio UEFI non provato (il firmware OVMF usato qui non vede il controller); non usa i lettori CD né i dischi collegati a macchina accesa |
| `xhci` | controller USB 3 (per classe PCI) | provato, anche con hub e collegamento a caldo |
| `ehci` | controller USB 2 (per classe PCI), con i compagni UHCI/OHCI | provato, anche con collegamento a caldo |
| `uhci` | controller USB 1.1 Intel/VIA (per classe PCI) | provato, anche con hub |
| `ohci` | controller USB 1.1 degli altri produttori (per classe PCI) | provato, anche con hub |
| `usbhid` | tastiere, mouse, tavolette e schermi touch USB (multitouch HID: il primo dito è il puntatore) | provato; gli schermi touch su uno emulato con usbredir (`make test-touch`) |
| `usbnet` | rete via USB: adattatori Ethernet, docking station, telefoni (CDC-ECM, CDC-NCM, RNDIS) | provato su QEMU `usb-net` (RNDIS) e su un adattatore emulato con usbredir (ECM, NCM: `make test-usbnet`); sull'hardware vero non verificato |
| `usblan` | adattatori USB-Ethernet Realtek RTL8152/8153/8156 e ASIX AX88179/178A | provato su quattro chip emulati (`make test-usbnet`); mai provato su hardware |
| `usbaudio` | cuffie, casse, DAC e microfoni USB (classe audio 1 e 2, feedback asincrono) | provato su QEMU `usb-audio` (classe 1) e su una cuffia emulata con usbredir (classe 2, microfono: `make test-usbaudio`); sull'hardware vero non verificato |
| `usbstorage` | chiavette e dischi USB (bulk-only, SCSI); espelle le chiavette Wi-Fi in modalità CD | provato, anche come disco di sistema; l'espulsione su una chiavetta emulata (`make test-modeswitch`) |
| `uvc` | webcam USB (classe video, UVC 1.0–1.5): YUY2, NV12, MJPEG, su xHCI | scritto per intero (descrittori, negoziazione, isocroni o bulk, ricomposizione: `cargo test -p justdk`); provato su una webcam emulata con usbredir (`make test-cam`: probe, commit, flusso isocrono YUY2 e flusso bulk MJPEG, immagine e colori, e un programma Linux su `/dev/video0`); sull'hardware vero non verificato |
| `btusb` | Bluetooth USB (classe E0/01/01), Realtek RTL8852BU/8852AU/8852CU/8761BU/8822CU Intel 8260–AX211/BE200, MediaTek MT7921/MT7922/MT7902/MT7925 e Qualcomm QCA6174/QCA9377/WCN6855/WCN785x con il firmware | provato su un RTL8852BU, un Intel AX210, AX201 e AX200, un MediaTek MT7922 e un Qualcomm QCA6174 emulati (`make test-bt`); sui chip veri non verificato |
| `e1000` | Intel 82540/82545/82574 | provato |
| `e1000` | Intel 8254x, 8257x, 82583 | stessa interfaccia, non provato su hardware |
| `e1000` | Intel 82577/82578/82579, I217, I218, I219 | non verificato su hardware |
| `vmxnet3` | rete delle macchine virtuali VMware (`15ad:07b0`) | provato solo in QEMU, mai in VMware: DHCP, ping, interrupt, sospensione; una coda, niente calcoli affidati alla scheda, il cavo staccato non si nota |
| `igb` | Intel 82576 | provato (MSI-X) |
| `igb` | Intel 82575, 82580, I350, I354, I210, I211, I225, I226 (2,5 Gbit) | stessa interfaccia, non provato su hardware |
| `rtl8139` | Realtek RTL8139 e schede derivate | provato |
| `pcnet` | AMD PCnet-PCI II e successive | provato |
| `virtionet` | schede di rete virtio (legacy e moderna) | provato |
| `virtioinput` | mouse, tavoletta e schermo touch virtio (`virtio-mouse`, `virtio-tablet`, `virtio-multitouch`): eventi Linux in coda 0, il primo dito è il puntatore, il tocco lungo il tasto destro | provato in QEMU (`-device virtio-multitouch-pci`) |
| `rtl8169` | Realtek RTL8169 (I/O, linea classica), RTL8111/8168 (MSI, MSI-X), RTL8125 2,5 Gbit (MSI-X) | provato su modello |
| `rtl8169` | Realtek RTL810x e le altre revisioni | stessa interfaccia, non provato su hardware |
| `alc` | Atheros/Qualcomm AR8131, AR8132, AR8151, AR8152, AR8161, AR8162, AR8171, AR8172, Killer E2200, E2400, E2500 | provato su modello: AR8131, AR8152, AR8161, E2200 (DHCP, ping, interrupt; sospensione su AR8131 e AR8161); mai provato su hardware |
| `msk` | Marvell Yukon 2: 88E8021–88E8075 (anche con marchio SysKonnect e D-Link), solo rame e solo la prima porta | provato su modello: 88E8053, 88E8056, 88E8040, 88E8059 (DHCP, ping, interrupt, sospensione); mai provato su hardware |
| `bge` | Broadcom NetXtreme e NetLink su PCI Express: BCM5721–5762, 5906, 57760–57795, solo rame (non i 5700–5705, 5714 e 5780 su PCI/PCI-X) | provato su modello: BCM5751, 5755, 5906, 5720, 57766 (DHCP, ping, interrupt, sospensione); mai provato su hardware |
| `aq` | Aquantia/Marvell AQtion da 5 e 10 Gbit: AQC100, 107–109, 111, 112 e la seconda generazione AQC113–116, solo rame e fino a 1514 byte per trama | provato su modello: AQC107, AQC108, AQC113 (DHCP, ping, interrupt, sospensione); mai provato su hardware |
| `hyperv` | macchine virtuali Hyper-V (generazione 1 e 2): bus VMBus, dischi SCSI, scheda di rete, tastiera e mouse sintetici; i dischi IDE della generazione 1 restano ad `ata`, lo schermo al framebuffer del firmware. Mancano i servizi di spegnimento, ora e battito, più code per dispositivo e il cambio di risoluzione | provato su modello (dischi anche di sistema, DHCP, ping, tastiera, mouse, due processori, sospensione, versioni vecchie dei protocolli); mai provato su un Hyper-V vero |
| `iwlwifi` | Wi-Fi Intel AX200, AX201, AX210, AX211, BE200 (e le CNVi Killer) | scritto per intero (accensione, firmware e PNVM da `system/firmware/iwlwifi`, comandi di inizio, contesti, stazioni e code, ricezione, trasmissione, `wifi_register`); ricerca, cifratura e velocità le fa il kernel. Ogni passo scrive `stage N` nel registro. Non provato su hardware |
| `mt7921e` | Wi-Fi MediaTek MT7921, MT7922, MT7920 e MT7925 (AMD RZ608/RZ616/RZ717, Wi-Fi 6/6E/7) e chiavette USB MT7921U/MT7925U (richieste vendor ed endpoint bulk) | scritto per intero (proprietà della scheda, anelli DMA, patch della ROM e codice RAM da `system/firmware/mediatek`, messaggi MCU, indirizzo MAC, record BSS e stazione, ricezione, trasmissione, `wifi_register`); per l'MT7925 la mappa dei registri, i comandi unificati, i descrittori connac3 e il canale chiesto con `ROC`; ricerca e cifratura le fa il kernel. Ogni passo scrive `stage N` nel registro. Non provato su hardware |
| `ath10k` | Wi-Fi Qualcomm Atheros QCA6174 e QCA6164 (`168c:003e`, `168c:0041`) e QCA9377 (`168c:0042`), Wi-Fi 5 | scritto per intero (reset della scheda, copy engine, BMI con OTP, dati della scheda e firmware da `system/firmware/ath10k`, HTC, WMI con la memoria chiesta dal firmware, anello di ricezione HTT, vdev da stazione, ascolto con scansioni passive, peer e collegamento, ricezione da HTT e `MGMT_RX`, trasmissione HTT, `wifi_register`); ricerca e cifratura le fa il kernel, ma senza la modalità raw del firmware i dati cifrati potrebbero non passare (vedi il README). Ogni passo scrive `stage N` nel registro. Non provato su hardware |
| `brcmfmac` | Wi-Fi Broadcom con la stazione nel firmware: BCM43602, 4350, 4356, 4358, 43570, 4366, 4371 | scritto per intero; prova con una scheda simulata (`tools/qemu/brcm.c`): rete aperta, WPA2, nascosta, riconnessione. **Mai provato su hardware**. Niente WPA3, niente sospensione. Limiti in [`system/drivers/brcmfmac`](../system/drivers/brcmfmac/README.md) |
| `ath11k` | Wi-Fi Qualcomm QCA6390 (`17cb:1101`) e WCN6855 (`17cb:1103`), Wi-Fi 6 | scritto per intero (reset, firmware via MHI da `system/firmware/ath11k`, QMI con memoria, dati della scheda e M3, copy engine, HTC, WMI, anelli dei dati, `wifi_register`); ricerca e cifratura le fa il kernel. Provati sul PC di build solo i messaggi: **mai provato su una scheda né su un modello**. QCN9074 (`17cb:1104`) è riconosciuta e rifiutata; niente sospensione |
| `rtw88` | Wi-Fi Realtek RTL8821CE (`10ec:b821`, `10ec:c821`), RTL8822BE (`10ec:b822`) e RTL8822CE (`10ec:c822`, `10ec:c82f`, due antenne), Wi-Fi 5; RTL8723DE (`10ec:d723`), Wi-Fi 4 a 2,4 GHz; le chiavette USB con gli stessi chip: RTL8821CU/RTL8811CU (`0bda:c811`, …), RTL8822BU (`0bda:b812`, …), RTL8822CU (`0bda:c82c`, …), RTL8723DU (`0bda:d723`, `7392:d611`) | scritto per intero (accensione ed eFuse, firmware da `system/firmware/rtw88` caricato con le pagine riservate e il DDMA, MAC, tabelle di BB e RF, canali e potenza, calibrazione I/Q dal firmware, sull'RTL8822CE calibrazione dei DAC e correzioni dell'eFuse, sull'RTL8822BE soglie CCA e front-end per tipo di RFE, sull'RTL8723DE firmware a pagine, calibrazione LC, calibrazione I/Q fatta dal driver e antenna al Wi-Fi con la coesistenza Bluetooth in modo solo Wi-Fi, ricezione, trasmissione, `wifi_register`; su USB registri con richieste di controllo, pacchetti sugli endpoint bulk con la somma del descrittore, code secondo gli endpoint OUT, thread sull'endpoint bulk IN); ricerca, cifratura e velocità le fa il kernel. Ogni passo scrive `stage N` nel registro. Non provato su hardware |
| `rtw8852be` | Wi-Fi Realtek RTL8852BE (`10ec:b852`, `10ec:b85b`), RTL8852CE (`10ec:c852`) e RTL8852AE (`10ec:8852`, `10ec:a85a`) | scritto per intero (firmware, MAC, tabelle di BB e RF, canali, ricezione, trasmissione, `wifi_register`), ma senza calibrazioni della radio né tabelle della potenza; ogni passo scrive `stage N` nel registro. Non provato su hardware |
| `ps2kbd`, `ps2mouse` | tastiera e mouse PS/2 | provati |
| `i2cdw` | controller I²C DesignWare: Intel LPSS (Skylake e successivi, Apollo/Gemini Lake, per classe PCI) e AMD (`AMDI0010`, `AMD0010`) | provato su un controller simulato (`cargo test -p justi2c`); sull'hardware vero non verificato |
| `i2chid` | touchpad, touchscreen, tastiere e mouse HID su I²C (`PNP0C50`): touchpad di precisione di Windows con i gesti | provato su un touchpad simulato; sull'hardware vero non verificato |
| `sdhci` | lettori di schede SD/MMC standard (per classe PCI): Intel, O2 Micro, Ricoh, AMD, Genesys GL9750/GL9755/GL9763E/GL9767 | provato con ADMA2, SDMA e senza DMA, schede SD e SDHC; i Genesys usano la stessa interfaccia (25 MHz, l'ultimo descrittore ADMA chiude), non provati su hardware |
| `rtsx` | lettori di schede Realtek su PCIe: RTS5209, RTS5227, RTS522A, RTS5229, RTS5249, RTS524A, RTS525A, RTS5260, RTS5261, RTS5228, RTS5264, RTL8411, RTL8411B, RTL8402 (SD, SDHC/SDXC, MMC) | scritto per intero (buffer dei comandi del chip, PLL a spettro espanso, alimentazione della scheda per ogni famiglia, DMA con tabella scatter-gather, bus a 4 bit a 25 MHz, sospensione); niente interruzioni, il driver interroga lo stato. Non provato su hardware |
| `hda` | audio HD Intel (per classe PCI), codec Realtek, Conexant, IDT, VIA, Cirrus | provato con uscita di linea e altoparlante, e la registrazione da microfono e ingresso di linea (`hda-duplex`); sui codec veri non verificato. Suono dai monitor HDMI e DisplayPort: provato con un codec finto, mai su una scheda vera |
| `ac97` | audio AC'97 Intel ICH, SiS, nVidia, AMD | provato (82801AA) |
| `virtiosound` | audio virtio delle macchine virtuali (`1af4:1059`) | provato in QEMU: riproduzione, microfono, sospensione; usa la prima uscita e il primo ingresso a 16 bit |
| `bochsvga` | schermo di QEMU (VGA standard, bochs-display), Bochs, VirtualBox VBoxVGA, QXL | provato in QEMU |
| `vmsvga` | VMware SVGA II: VMware, VirtualBox VMSVGA | provato in QEMU |
| `virtiogpu` | virtio GPU (2D), fino a 16 monitor | provato |
| `cirrus` | Cirrus Logic GD5446 (QEMU `-vga cirrus`), 640x480 e 800x600 | provato in QEMU |
| `intelgpu` | grafica integrata Intel, da Broadwell (Gen8) a Arrow Lake e, solo per i monitor, Lunar Lake; Atom compresi (Apollo, Gemini, Jasper, Elkhart Lake); per le altre Intel (Arc, Haswell e precedenti) solo schermo col nome giusto | tiene lo schermo del firmware col nome vero della scheda, legge il chip (GTT globale, memoria rubata, unità dai fusibili, frequenze, cosa mostra il display) fa eseguire comandi al motore di rendering (ring, contesto logico, execlists; su Meteor e Arrow Lake dal firmware GuC) e lo offre ai programmi come `/dev/dri/renderD129` (interfaccia i915, per iris e anv di Mesa, hasvk su Broadwell): uno spazio di indirizzi con tabelle a 4 livelli e un contesto per ogni VM, i batch dal thread del driver, reset del motore se un batch si blocca. Imposta le tabelle di cache (MOCS), le correzioni per gli errori noti dei chip e i registri che i programmi possono scrivere, come Linux. Da Broadwell a Lunar Lake accende i monitor HDMI, DVI e DisplayPort, col suono e anche dietro un hub MST, cambia risoluzione e li affianca o duplica, anche sulle porte USB-C dei portatili da Ice Lake in poi (niente Thunderbolt). Ogni passo scrive `intelgpu stage N` nel registro. Lo schermo è provato su un nostro modello, il motore su GPU finte: niente provato su hardware |
| `amdgpu` | AMD Radeon RX 6000 (RDNA2: Navi 21, 22, 23, 24; RX 6400–6950 XT), RX 5000 (RDNA1: Navi 10, 12, 14; RX 5300–5700 XT), RX 7000 (RDNA3: Navi 31, 32, 33; RX 7600–7900 XTX), Vega (GCN 5: RX Vega 56 e 64, Radeon VII) e la grafica dei Ryzen da 2000 a 5000 (Raven, Picasso, Renoir, Cezanne), grafica RDNA3 dei Ryzen 7040 e 8040 (Phoenix, Hawk Point), RDNA3.5 dei Ryzen AI 9 (Strix Point) e RDNA2 dei Ryzen 6000, 7020, 7000 e 9000 da tavolo e dello Steam Deck; monitor anche su HD 7700–7900, R7 240, 250, 260 e 360, R9 270, 280, R9 285, 290, 380, 390 e Fury, RX 400 e 500, RX Vega, RX 7000, sulla grafica integrata di Kaveri, Kabini, Mullins, Carrizo, Stoney e dei Ryzen da 2000 a 7000 e AI 9 (Strix Point) e su Van Gogh; per le altre AMD (RX 9000, altri Ryzen AI) solo generazione e schermo | tiene lo schermo del firmware col nome vero della scheda, legge la memoria video e la tabella di discovery (versione e indirizzi di ogni blocco), avvia il processore di sicurezza (PSP) se dorme, apre il suo ring e gli passa la regione protetta (TMR) e i firmware di SMU, SDMA, CP e RLC (che poi avvia il motore grafico), fa eseguire comandi al motore SDMA 0 da un ring in memoria video, poi avvia il motore grafico (RLC, CP, ring GFX 0, tabelle delle pagine a 4 livelli, uno spazio di indirizzi per programma) e lo offre a radv e radeonsi di Mesa come `/dev/dri/renderD130` (`linux/amdgpu.rs` nel kernel). Accende i monitor (HDMI, DVI, DisplayPort, schermo del portatile) nella misura e disposizione chieste, con i programmi del BIOS video per i trasmettitori o, sui Ryzen 6000, 7000 e AI 9 e sulle RX 7000, col microcontrollore del display (DMUB): provato solo contro una scheda finta. Se un lavoro non finisce in 10 secondi la GPU non si usa più fino al riavvio: non c'è il reset. Mancano code compute e SDMA per i programmi, video, gestione dei consumi. Dalla fase 9 in poi il codice del driver non è mai stato eseguito, nemmeno in emulazione (QEMU non ha una Radeon). Ogni passo scrive `amdgpu stage N` nel registro. Mai provato su hardware |
| `nvgpu` | NVIDIA, da Kepler (GTX 600) a Blackwell (RTX 50) | tiene lo schermo del firmware col nome vero della scheda e legge il chip (famiglia e nome in codice dai registri PMC_BOOT), controlla che sia sveglio (motori fuori dal reset, orologio PTIMER che avanza). Da Kepler ad Ampere (GTX 600 – RTX 30) accende i monitor (HDMI, DVI, DisplayPort, pannelli eDP), anche più d'uno, e cambia risoluzione: legge il BIOS video (connettori, script, limiti dei clock), addestra i link DisplayPort e programma il motore video (`evo` fino a Pascal, `nvd` da Volta). Da Ada (RTX 40) in poi i monitor passano dal firmware GSP di NVIDIA: resta lo schermo del firmware. Nessuna accelerazione. Provato solo su una scheda simulata nei test. Prende ogni scheda video NVIDIA con la regola `pci-vendor 10de 03`. Non provato su hardware |
| `fbgeneric` | qualunque altra scheda (Intel, AMD, NVIDIA, Hyper-V, ATI di QEMU…): usa il framebuffer del firmware (GOP o VESA) | provato in QEMU (`ati-vga`) |

`fbgeneric` non cambia risoluzione: tiene il modo scelto dal firmware. Il
loader UEFI sceglie un modo grande del GOP (non più 1024x768 fisso), così
anche sulle schede vere lo schermo è nitido.

Il pulsante di accensione, la batteria, l'alimentatore, il coperchio e le
temperature dei portatili non hanno un driver: li gestisce il kernel
eseguendo l'AML del firmware (ACPI, vedi
[architettura](architettura.md#acpi-e-aml), `make test-acpi`).

Il Wi-Fi c'è sopra il driver: la stazione del kernel (`justwifi`: reti
aperte, WPA2-PSK, WPA3-SAE con PMF, CCMP) è provata con `make test-wifi`,
dove una scheda virtio porta i frame 802.11 fino a un simulatore di access
point (`scripts/wifi/apsim.py`). I driver per le schede vere, `iwlwifi`
(Intel), `rtw88` e `rtw8852be` (Realtek), `mt7921e` (MediaTek), `ath10k` e `ath11k` (Qualcomm), `brcmfmac` (Broadcom), sono scritti ma non ancora provati su
hardware.

Per una prova ripetibile su una scheda fisica, vedere [Prova del Wi-Fi su
hardware reale](wifi-hardware-test.md).

Mancano ancora i driver per: l'accelerazione e il cambio di risoluzione
di molte schede video vere (le NVIDIA hanno `nvgpu`, che fino alle RTX 30 accende i
monitor ma non fa eseguire comandi, mai provato su una scheda vera; le AMD più vecchie delle RX 5000 tramite `fbgeneric`; le Intel integrate hanno `intelgpu`, che accende i monitor e passa i
batch di Mesa al motore di rendering ma non è ancora provato su hardware; le
AMD RX Vega, RX 5000, 6000 e 7000 hanno `amdgpu`, che fa lo stesso per radv e radeonsi, anche lui
mai provato su una scheda vera).

### Provare un driver sul computer vero

I driver scritti senza la scheda (`iwlwifi`, `rtw88`, `rtw8852be`, `mt7921e`, `ath10k`, `ath11k`, `brcmfmac`, `intelgpu`, `amdgpu`, `nvgpu`, `rtsx`)
scrivono ogni passo nel registro di sistema. Per mandarlo a chi sviluppa:
si avvia justOS dalla chiavetta, si inserisce una seconda chiavetta (FAT32) e
nel Terminale si scrive `log save`: il registro finisce in
`justos-log.txt` sulla chiavetta. Le righe che contano iniziano col nome del
driver (`intelgpu stage 8: the render engine ran the commands` vuol dire che
la GPU esegue i comandi di justOS, `intelgpu stage 10` che la offre ai
programmi). Per provare la GPU Intel con Mesa, prima di `log save`:
`cd sys:/usr/bin` e `./vulkaninfo --summary` (deve dire «Intel(R) ... Graphics»). Per le AMD RX Vega, RX 5000, 6000 e 7000
la riga da cercare è `amdgpu stage 8: SDMA0 wrote 0xdeadbeef`: la GPU ha
eseguito i comandi di justOS con i firmware avviati da justOS. `amdgpu stage
10` vuol dire che anche il motore grafico li esegue, `amdgpu stage 11` che la
scheda è offerta ai programmi.

### Il pacchetto

Con `make` i pacchetti si creano da soli in `build/drivers/`. A mano:

```sh
cd system && cargo build --release -p esempio
tools/target/release/justtool pack system/drivers/esempio/driver.manifest \
    system/target/x86_64-unknown-none/release/esempio esempio.jdp
tools/target/release/justtool inspect esempio.jdp
```

`justtool pack` controlla il manifesto e che il modulo sia un'immagine
caricabile: ELF64, indipendente dalla posizione, con le sole rilocazioni
relative e il punto d'ingresso giusto.

Formato `.jdp` (interi little-endian):

```text
offset  dim.  campo
     0     8  "JUSTDRVP"
     8     4  versione del formato (1)
    12     4  versione dell'ABI dei driver
    16     4  posizione del manifesto    20  4  lunghezza
    24     4  posizione del modulo       28  4  lunghezza
    32     4  CRC-32 di tutto ciò che segue l'intestazione
    36     4  riservato
    40        manifesto (UTF-8), modulo (ELF64)
```
