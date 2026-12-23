# Architettura di justOS

## Avvio

```
 firmware ──► JustBoot (BIOS o UEFI) ──► kernel ──► driver di avvio ──► sys: ──► tutti i driver ──► shell
```

### L'immagine del disco

`justtool image` produce un disco con partizioni MBR che si avvia sia da BIOS
sia da UEFI:

| Settori | Contenuto |
|---|---|
| 0 | MBR: codice dello stadio 1, tabella di avvio (da 0x180, firma `ARCB` a 0x190), tabella delle partizioni |
| 1–63 | stadio 2 del loader BIOS |
| 2048– (partizione 2, tipo 0xEF) | partizione di sistema EFI, FAT16: `EFI/BOOT/BOOTX64.EFI`, `JUSTOS/BOOT.CTL` e i due **slot di sistema** `JUSTOS/SLOTA.BIN`, `JUSTOS/SLOTB.BIN` (24 MiB l'uno, `make SLOT_SIZE=…`) |
| partizione 1 (tipo 0xAC) | il volume JustFS "System", che diventa `sys:` |

Uno **slot** contiene una versione del sistema: un settore di intestazione
(versione, posizioni, SHA-256 del resto), il kernel (immagine piatta) e il
pacchetto di avvio. Su un disco nuovo i due slot contengono lo stesso
sistema; `BOOT.CTL` (un settore) dice quale si avvia. I file sono contigui:
il loader BIOS e il kernel li raggiungono per settori, il loader UEFI come
file. La tabella di avvio dell'MBR punta a `BOOT.CTL` e, per il caso in cui
sia illeggibile, al kernel e al pacchetto dello slot A. Vedi
[Aggiornamenti del sistema](#aggiornamenti-del-sistema-ab).

Il **pacchetto di avvio** è un piccolo volume JustFS in sola lettura con
tutti i driver che vengono con il sistema: in `drivers/` quelli marcati
`boot = yes` (dischi, controller USB, tastiere e chiavette USB), in
`system/` gli altri. Il loader lo carica in memoria e il kernel lo monta
come `boot:`. Così il kernel può leggere il disco di sistema con un driver
normale, invece di averne uno incorporato, e una versione del sistema
porta con sé i suoi driver.

### Il CD live

`justtool iso` produce un CD ISO 9660 con un catalogo El Torito per BIOS e
per UEFI (`tools/justtool/src/iso.rs`):

| Settori da 2048 byte | Contenuto |
|---|---|
| 16–22 | descrittori del volume, catalogo di avvio, cartella radice (vuota) |
| 23 | stadio 1 con la sua tabella di avvio (il BIOS lo carica senza emulazione) |
| poi | stadio 2, kernel |
| poi | immagine FAT dell'avvio UEFI: `BOOTX64.EFI`, `KERNEL.BIN`, `BOOTPACK.IMG`, `SYSTEM.IMG` |

`SYSTEM.IMG` è il volume "System" (192 MiB, `make LIVE_SIZE=…`). Il loader
BIOS legge il pacchetto di avvio e il volume di sistema direttamente dai
settori dell'immagine FAT, dove i file sono contigui e allineati a 2048
byte. Entrambi i loader caricano il volume di sistema in memoria e lo
passano nella `BootInfo`; il kernel lo monta come `sys:` (in memoria: le
modifiche si perdono allo spegnimento). Così non serve un driver per i
lettori CD.

### JustBoot per BIOS (`boot/bios`)

- **Stadio 1** (512 byte, nell'MBR o nel primo settore di avvio del CD):
  legge lo stadio 2 con INT 13h esteso. La tabella di avvio dà posizioni e
  dimensioni in settori da 512 byte e dice se il disco è un CD: lì i
  settori sono di 2048 byte e i loader convertono.
- **Stadio 2**, in modo reale e "unreal":
  1. abilita la linea A20;
  2. sceglie lo slot da `BOOT.CTL` (sotto) e carica il suo kernel a 1 MiB,
     il pacchetto di avvio subito dopo e, da un CD live, il volume di
     sistema dopo ancora;
  3. legge la mappa della memoria (E820), copia il font 8×16 del BIOS e
     cerca la tabella RSDP di ACPI;
  4. sceglie con VBE un modo grafico lineare a 32 bit (preferito
     1024×768), altrimenti resta in modo testo 80×25;
  5. costruisce le tabelle delle pagine, passa in modo lungo a 64 bit e
     salta al kernel con `rdi` = indirizzo fisico della `BootInfo`.

### JustBoot per UEFI (`boot/uefi`)

È un'applicazione EFI scritta in Rust senza librerie: le strutture e i
GUID UEFI che usa sono dichiarati a mano in `efi.rs`. Esegue gli stessi
passi del loader BIOS con i servizi del firmware:

1. dalla partizione da cui è stato avviato (Loaded Image + Simple File
   System) sceglie lo slot da `JUSTOS/BOOT.CTL` e lo carica; su un CD live
   legge invece `KERNEL.BIN`, `BOOTPACK.IMG` e `SYSTEM.IMG`;
2. sceglie un modo grafico con il Graphics Output Protocol;
3. prende l'RSDP dalla tabella di configurazione;
4. costruisce le tabelle delle pagine, legge la mappa della memoria e la
   converte nel formato E820, poi chiama `ExitBootServices`;
5. salta al kernel come il loader BIOS.

Il kernel non viene caricato a 1 MiB, ma dove il firmware ha spazio, a un
indirizzo ≡ 1 MiB (mod 2 MiB). Così le pagine da 2 MiB del kernel restano
allineate. La memoria che il loader ha allocato (kernel, pacchetto, tabelle,
mappa) è segnata come riservata. Il firmware non fornisce un font: il kernel
usa il suo (`console/font.rs`).

### La consegna: `BootInfo`

Struttura `#[repr(C)]` definita in `system/kernel/src/boot.rs` (e copiata
in `stage2.asm` e in `boot/uefi`): mappa della memoria, framebuffer
(indirizzo, dimensioni, posizione dei canali di colore), font, posizione e
dimensione del kernel, del pacchetto di avvio e del volume di sistema di un
CD live, RSDP, tipo di loader e lo slot avviato (con i segni "in prova" e
"l'altro non è partito").

### Aggiornamenti del sistema (A/B)

Un aggiornamento di justOS è un'immagine di slot (`justtool slot`,
`justos-<versione>.slot`). Il kernel (`sysupdate.rs`) la scrive nello slot
che **non** è in esecuzione, la rilegge e ne controlla lo SHA-256, e solo
allora la rende quella che parte, **in prova**. `BOOT.CTL` tiene lo slot
attivo, i tentativi che gli restano e quali slot sono noti per funzionare:

```
BOOT.CTL: "ARCCTL01" · settore di A · settore di B · settori per slot
          slot attivo · tentativi · slot che funzionano (bit) · numero di sequenza
          somma di controllo (i 128 dword sommano a 0)
```

1. Il loader avvia lo slot attivo. Se non è ancora noto per funzionare,
   consuma un tentativo (riscrive `BOOT.CTL`) e lo avvia "in prova"; con i
   tentativi finiti, o con l'intestazione rovinata, avvia l'altro.
2. Il nuovo sistema, se gira per 15 secondi, si dichiara funzionante.
   Un kernel panic durante la prova riavvia la macchina invece di fermarla;
   un sistema in prova che non trova il proprio disco si riavvia da sé.
3. Esauriti i due tentativi, il loader torna allo slot che funzionava; quel
   sistema se ne accorge, torna attivo e lo dice con una notifica.

Il sistema in esecuzione non viene mai scritto: un'interruzione di
corrente a metà aggiornamento lascia le cose come stavano. L'intestazione
dello slot nuovo si scrive per ultima.

Gli aggiornamenti arrivano dall'indice firmato degli aggiornamenti
(`system`: versione, indirizzo, dimensione e SHA-256 dell'immagine), lo
stesso delle app: con gli aggiornamenti automatici si installano da soli e
aspettano un riavvio, altrimenti Info sistema li propone. Info sistema
permette anche di annullare un aggiornamento in attesa e di tornare alla
versione precedente; dal terminale c'è `sysupdate`.

### Installazione su un disco del computer

Da una chiavetta USB, da una scheda di memoria o dal CD live justOS si
installa su un disco del computer, che viene cancellato
(`system/kernel/src/install/`, l'interfaccia in `gui/installer.rs`, dal
terminale `install-system`).

**Quando viene proposta.** All'avvio dell'interfaccia, prima della
configurazione iniziale, se il sistema gira da un mezzo rimovibile o da un
CD (`sys:` in memoria), non porta il segno `/system/installed` (un sistema
installato non lo propone più) e c'è almeno un disco su cui sta. "Prova
senza installare" la chiude senza toccare nessun disco.

**Il disco da cui gira non è mai fra quelli proposti.** Ogni disco fatto da
`justtool` ha una firma propria `0x4152xxxx` nell'MBR (0x1B8), ripetuta in
`BOOT.CTL` (0x1C); un disco installato ne riceve una a caso, diversa da
quelle dei dischi presenti. Il loader la passa al kernel nella `BootInfo` e
il kernel esclude il disco di `sys:` e ogni disco con quella firma, anche se
le sue partizioni non sono montate; `sys:` stesso si monta solo dal disco con
quella firma, così una chiavetta non gira sul volume di un disco già
installato. I lettori CD non sono mai elencati.

**Cosa c'è su un disco.** Per ogni disco l'elenco dice modello, dimensione,
bus (SATA, NVMe, USB, virtio…) e cosa contiene, letto dalla tabella delle
partizioni (MBR o GPT, i tipi e i GUID) e dai primi settori di ogni
partizione: "contiene Windows (NTFS)", "contiene Windows (cifrato con
BitLocker)", "contiene justOS", "contiene Linux", "è vuoto"… I dischi troppo piccoli, protetti da scrittura o con
settori diversi da 512 e 4096 byte compaiono ma non si possono scegliere;
quelli da 4096 si possono scegliere solo se justOS è partito da UEFI.

**La conferma.** Ogni disco ha un codice di 6 cifre esadecimali, dallo
SHA-256 di nome, modello, dimensione e primi due settori. L'interfaccia mostra
il disco con tutto quello che contiene, dice che verrà cancellato, e arma
"Cancella e installa" (che non è il pulsante predefinito) solo dopo la
casella "Ho capito, cancella questo disco"; dal terminale serve
`install-system <disco> --yes-erase <codice>`. Il codice viene ricalcolato
quando l'installazione parte: se il disco è cambiato (un altro disco con lo
stesso nome, partizioni nuove) non si scrive niente.

**Cosa viene scritto**, con la stessa disposizione di `justtool image`:

1. si smontano i volumi del disco, si azzerano il primo MiB e gli ultimi
   20 KiB (la GPT di riserva: un firmware UEFI non deve più vederla);
2. si formatta il volume JustFS "System" fino alla fine del disco (al più
   2 TiB, il limite dell'MBR);
3. si copiano i file del sistema in esecuzione, uno per uno (non i blocchi:
   il volume nuovo è grande quanto il disco), prima il sistema e poi le app
   (`/apps`, `/store`, `/usr`, `/opt`). Restano sul mezzo le impostazioni, i
   permessi, il proxy e l'installatore stesso: il computer nuovo parte con
   la configurazione iniziale. `/tmp` e la coda degli aggiornamenti si
   copiano vuote;
4. si rimonta il volume, si rilegge ogni file confrontandone lo SHA-256 e si
   controlla il volume (`check`);
5. la partizione EFI (FAT16): i due slot con il sistema in esecuzione (dallo
   slot avviato o, dal CD, da `sys:/system/install`, che `justtool iso` ci
   mette), `BOOTX64.EFI`, `BOOT.CTL` con la firma nuova, e si rileggono;
   poi lo stadio 2 e, per ultimo, l'MBR. Un'interruzione prima dell'ultimo
   passo lascia un disco che non parte, mai uno che parte a metà.

Il loader UEFI è in `\EFI\BOOT\BOOTX64.EFI`, il percorso che ogni firmware
prova da sé: non si scrivono voci nella NVRAM. Lo stesso disco parte anche
da BIOS. Con shim (vedi [avvio sicuro](avvio-sicuro.md)) lì c'è shim,
firmato da Microsoft, e accanto `GRUBX64.EFI` (il loader firmato da justOS)
e `MMX64.EFI`; il certificato da registrare è in `\JUSTOS\JUSTOS.CER`.
L'installatore copia questi file come li trova.

**Dischi con settori da 4096 byte** (4K nativi, UFS). La disposizione in byte
è la stessa. La tabella delle partizioni e la FAT contano nei settori del
disco, perché le legge il firmware (cluster da un settore); le strutture di
justOS (tabella di avvio nell'MBR, `BOOT.CTL`, slot) contano sempre in unità
da 512 byte (`Disk::read_units` e `write_units`: un settore scritto in parte
si rilegge prima). Il BIOS non sa avviare questi dischi: ci si installa, e si
parte, solo da UEFI; lo stadio 2 c'è lo stesso, per installare da lì su un
altro disco. Provato solo in QEMU (NVMe e SCSI; su UFS solo l'installazione,
non l'avvio), mai su un disco vero.

**Limiti.** Su dischi con settori da 512 byte oltre i 2 TiB se ne usano 2 (16
con settori da 4096); con Secure Boot attivo serve la chiave di justOS registrata con MokManager.

`make test-install` installa da un disco IDE, da una chiavetta USB e dal CD
su file che fanno da dischi (con un finto Windows su MBR e su GPT; SATA,
NVMe, virtio), con BIOS e con UEFI, e poi avvia da solo ogni disco
installato. Un disco NVMe da 4096 byte per settore è installato, avviato,
aggiornato e usato per installare su un altro disco; anche accanto a un
finto Windows. `STAGES="8"` esegue solo una parte.

## Memoria

Spazio di indirizzi virtuale (metà alta, uguale in tutti i processi):

| Inizio | Contenuto |
|---|---|
| `0xFFFF_8000_0000_0000` | mappa diretta di tutta la memoria fisica (pagine da 2 MiB) |
| `0xFFFF_9000_0000_0000` | heap del kernel |
| `0xFFFF_A000_0000_0000` | memoria dei dispositivi (MMIO), anche write-combining per il framebuffer |
| `0xFFFF_B000_0000_0000` | moduli dei driver |
| `0xFFFF_C000_0000_0000` | stack dei thread del kernel (64 KiB, con pagina di guardia) |
| `0xFFFF_FFFF_8000_0000` | immagine del kernel |

La metà bassa appartiene al programma in esecuzione.

- **Pagine fisiche**: una bitmap, costruita dalla mappa della memoria.
- **Heap del kernel**: lista libera ordinata per indirizzo, con fusione dei
  blocchi vicini. Cresce mappando nuove pagine.

## Kernel

| Parte | File | Cosa fa |
|---|---|---|
| CPU | `arch/` | GDT con TSS per processore, IDT, PIC 8259 rimappato a 32–47, PIT a 1 kHz, avvio degli altri processori (`smp.rs`) |
| scheduler | `task.rs` | thread del kernel su tutti i processori, round-robin preemptivo (10 ms), code di attesa, sleep |
| sincronizzazione | `sync.rs` | `IrqLock` (spinlock con interruzioni spente), `Mutex` (cede il processore mentre aspetta) |
| console | `console/` | terminale con sequenze ANSI su framebuffer, VGA testo e porta seriale; giornale di sistema; con la grafica attiva è una griglia mostrata dalla finestra Terminale |
| giornale su disco | `syslog.rs` | copia il giornale in `sys:/system/log` e tiene quello dell'ultima sessione (vedi sotto) |
| grafica | `gui/` | splash d'avvio, configurazione guidata, scrivania con animazioni, app di sistema, finestre dei programmi, schermata di errore ([gui.md](gui.md)); il disegno è nella libreria `justgfx` |
| Linux | `linux/` | caricatore ELF (statico o con `ld.so`) e chiamate di sistema Linux ([compat.md](compat.md)) |
| dispositivi | `dev/` | registro dei dispositivi, PCI, piattaforma (8042), IRQ condivisi, dischi e partizioni (`libs/justpart`: MBR con le partizioni logiche, GPT con i controlli e la copia di riserva), tastiera, interfacce di rete, uscite audio (conversione, volume, WAV), controller video (risoluzioni) |
| driver | `driver/` | gestore dei driver, caricatore ELF dei moduli, tabella `KernelApi` |
| file | `fs/` | volumi, percorsi `volume:/cartella/file`, montaggio automatico |
| rete | `net/` | ARP, IPv4, ICMP, UDP, DHCP, DNS (il secondo server risponde quando il primo tace) |
| musica | `player.rs`, `libs/justaudio` | MP3, FLAC e WAV decodificati in virgola fissa mentre suonano, con un paio di secondi di anticipo |
| programmi | `user.rs` | processi, spazi di indirizzi, caricatore, chiamate di sistema (anche le finestre, `WIN_*`) |
| negozio | `store.rs` | i pacchetti di `sys:/store`: elenco, installazione, rimozione |
| ACPI | `acpi/` | tabelle, spegnimento (`_PTS`, S5), riavvio, pulsante di accensione; l'AML del firmware: GPE, embedded controller, batteria, alimentatore, coperchio, temperature |
| sospensione | `sleep.rs`, `acpi/sleep.rs`, `dev/pm.rs` | sospensione in RAM (S3) e a corrente accesa (s2idle): dispositivi, processori, firmware e risveglio |
| shell | `shell.rs` | l'interfaccia a riga di comando |

### Il giornale dopo un blocco

Il giornale vive in memoria (64 KiB). Quando il sistema è su un disco, un
thread aggiunge ogni due secondi le righe nuove a `sys:/system/log/current.log`
(1 MiB al massimo). All'avvio quello della sessione prima diventa
`previous.log`. Il file `running` c'è solo mentre il sistema è acceso: se
all'avvio c'è ancora, la sessione prima non è finita spegnendo (è mancata la
corrente, il sistema si è bloccato), il suo giornale resta anche in
`crash.log` e una notifica lo dice.

Un panico del kernel non scrive sul disco: potrebbe avere in mano strutture
rovinate. Mette il suo messaggio nel giornale e lascia al resto del sistema
fino a tre secondi per salvarlo. Se succede a interruzioni spente (in un
gestore di interruzione, con in mano lo scheduler) ci riescono solo gli altri
processori, e non se si è fermato il primo, che tiene l'orologio e le
interruzioni dei dischi: allora restano le righe fino a due secondi prima.
Dal Terminale: `log previous` e `log crash`.

### ACPI e AML

Il firmware descrive il computer con le tabelle ACPI; la DSDT e le SSDT
contengono codice, l'AML, che solo lui sa come parla al suo hardware:
quanto è carica la batteria, se il coperchio è chiuso, quanto è caldo il
processore. justOS lo esegue con il suo interprete, `justaml`
(`system/libs/justaml`, senza `std`, provato anche sul PC di sviluppo con
`cargo test -p justaml` e con le tabelle di portatili veri). Copre l'AML
che i firmware usano davvero: tipi, pacchetti, campi (anche Index e Bank),
buffer field, metodi con argomenti e variabili locali, `While` con limite
di tempo, mutex ed eventi, `Notify`, `_OSI` (risponde come Windows, come
fa Linux), regioni in memoria, I/O, configurazione PCI, embedded controller
e CMOS.

Nel kernel (`acpi/`) l'interprete vive in un thread suo, `acpi`, con uno
stack da 1 MiB: carica le tabelle, chiama `_REG`, `_STA` e `_INI` dei
dispositivi, prende le porte dell'embedded controller (dalla ECDT o dal
`_CRS` del dispositivo PNP0C09) e abilita i GPE con un metodo `_Lxx`/`_Exx`.
L'interruzione SCI segna quali GPE sono scattati e lo sveglia; lui esegue
i metodi (per l'embedded controller, i `_Qxx` degli eventi in coda) e
raccoglie i `Notify`. Il resto del kernel gli chiede qualcosa con
`aml::with` (una coda di lavori con risposta), così l'AML gira sempre in
un solo posto.

`acpi/power.rs` legge batterie (`_BIX` o `_BIF`, `_BST`), alimentatore
(`_PSR`), coperchio (`_LID`) e zone termiche (`_TMP`, `_CRT`) all'avvio, a
ogni `Notify` e ogni 30 secondi (10 per le temperature). Avvisa al 10% e al
5%, spegne il computer in modo pulito quando la batteria è vuota o una
zona resta sopra la temperatura critica. Lo stato si vede nel dock, nel
centro di controllo, in Info sistema e con `acpi` nel Terminale
(`acpi tree` mostra i dispositivi, `acpi eval` esegue un metodo).

`make test-acpi` prova il pulsante di accensione su PIIX4 e Q35 e un
«portatile»: QEMU con la SSDT di `scripts/acpi/laptop.asl` (batteria,
alimentatore, coperchio, zona termica), di cui scarica la batteria.

`acpi/i2c.rs` trova i dispositivi HID su I²C (`PNP0C50`) e il loro
controller, e li consegna al driver `i2cdw` (vedi
[i driver](driver.md#touchpad-dei-portatili-i2c)).

### Sospensione

La sospensione in RAM (S3) spegne tutto tranne la memoria; al risveglio
il sistema riparte da dove era. I portatili fatti per il Modern Standby
non hanno S3: lì la sospensione è a corrente accesa (s2idle), con i
dispositivi fermi, lo schermo nero e i processori nel loro stato di
riposo più profondo. justOS usa S3 se il firmware la offre, a meno che la
FADT dica di preferire s2idle (LOW_POWER_S0_IDLE_CAPABLE); altrimenti
s2idle, se qualcosa può svegliare il computer (gli eventi ACPI o una
tastiera PS/2). La chiedono il menu della scrivania, il tasto di
sospensione, la chiusura del coperchio o `suspend` nel Terminale
(`suspend 10` si risveglia da sola dopo 10 secondi, con la sveglia del
CMOS; `suspend idle` e `suspend ram` scelgono il modo; `suspend check`
dice se si può e come). `sleep.rs` fa i passi in ordine, e se uno
fallisce disfa quelli già fatti:

1. controlla che il firmware offra S3 (`\_S3`), o che qualcosa possa
   svegliare il computer da s2idle, e che ogni dispositivo con un driver
   abbia i suoi hook (`dev/pm.rs`, vedi [driver.md](driver.md#sospensione));
2. con la grafica attiva fa diventare nero lo schermo e mette su la
   schermata di blocco, se c'è una password: è la prima cosa che si vede
   al risveglio;
3. scrive i file system su disco (se la batteria si scarica, nulla va
   perso), avvisa il firmware (`_TTS`), trattiene l'I/O verso i
   dispositivi, salva la configurazione PCI e ferma i dispositivi, dai
   figli ai genitori;
4. arma i dispositivi che possono svegliare il computer (`_PRW`, `_DSW`),
   chiama `_PTS(3)` e ferma gli altri processori;
5. `acpi/sleep.rs` salva i registri sulla pila, scrive il vettore di
   risveglio nella FACS e SLP_EN nel chipset.

Al risveglio il firmware salta al vettore: è lo stesso trampolino in modo
reale che avvia i processori secondari (`arch/smp.rs`), che ricarica le
tabelle del kernel e torna in `enter` come se SLP_EN fosse appena stato
scritto. Poi, con le interruzioni spente: l'orologio (il tempo passato
dormendo si legge dal CMOS), la configurazione PCI, PIC e APIC, il timer,
la porta seriale, gli eventi del chipset; con le interruzioni accese: MSI
e MSI-X, gli altri processori, il controller PS/2, i dispositivi (dai
genitori ai figli), l'I/O trattenuto, `_WAK(3)`. Infine lo schermo: se era
ancora nel modo del firmware, il driver lo rimette (il BIOS di QEMU lascia
la scheda in modo testo), e l'interfaccia ridisegna tutto.

In s2idle i passi 1–3 sono gli stessi (senza `_TTS`); poi `acpi/sleep.rs`
arma i dispositivi che possono svegliare il computer per S0 e chiama le
funzioni `_DSM` del dispositivo Modern Standby (PNP0D80, quelle di Intel
e di Microsoft): schermo spento, ingresso nel riposo. Senza queste molti
portatili non scendono mai nel loro stato a basso consumo. Gli altri
processori si fermano in MWAIT (non girano a vuoto); sul primo, a
interruzioni spente, il PIC lascia passare solo le linee che svegliano:
lo SCI (tasto di accensione e di sospensione, coperchio e gli altri GPE
di risveglio, la sveglia del CMOS), la tastiera PS/2 e la linea della
sveglia; il mouse PS/2 è servito ma non sveglia. Anche il timer resta
fuori, quindi nessun thread gira e il tempo di attività si ferma, come in
S3. Il processore aspetta in MWAIT nello stato più profondo che offre (o
con HLT) finché il contatore di una di quelle linee si muove. Al
risveglio: l'orologio dal CMOS, il PIC, gli eventi del chipset, gli altri
processori, i dispositivi, l'I/O trattenuto, `_DSM` (uscita, schermo
acceso), lo schermo. La pressione del tasto di accensione che sveglia il
computer serve solo a quello: non lo spegne, nemmeno quando il firmware
la riporta un attimo dopo con un Notify.

`make test-acpi` sospende e risveglia la macchina su PIIX4, Q35 e UEFI con
due processori; con `SLEEP=1`, `make test-drivers` e `make test-audio`
provano ogni driver dopo un risveglio; `make test-display` ha i casi
`*-sleep` per gli schermi.

### Dispositivi e driver

Il kernel conosce i bus (PCI e piattaforma), non i dispositivi: tutto il
resto lo fanno i driver. Un driver è un'immagine ELF indipendente dalla
posizione. Il kernel la carica nella regione dei moduli, applica le
rilocazioni e chiama `just_driver_entry` con la tabella dei servizi
(`KernelApi`). In cambio riceve una `DriverInfo` con `probe` e `remove`. I
driver registrano dischi, sorgenti di input, interfacce di rete, uscite
audio e controller video; il kernel fa il resto: partizioni e volumi,
tastiera e mappe dei tasti, IP, conversione dei suoni, ridisegno
dell'interfaccia alla nuova risoluzione. La scelta
e l'installazione automatica sono descritte in [driver.md](driver.md).

I bus che il kernel non conosce li gestiscono i driver. Il driver di un
controller USB enumera i dispositivi collegati e li aggiunge al kernel come
figli del controller (`device_add`); il kernel sceglie per ognuno un
driver, come per un dispositivo PCI. Quando un dispositivo viene
scollegato, il kernel toglie lui e tutto quello che sta dietro (`device_remove`):
chiama `remove` dei driver, toglie dischi e interfacce e smonta i volumi.

Se il disco di sistema è USB, il kernel aspetta che i controller USB
abbiano enumerato i loro dispositivi prima di cercare `sys:`.

Le interruzioni arrivano dalle 16 linee classiche del PIC 8259, condivise
tra più dispositivi, o da MSI e MSI-X, che il kernel programma su un
vettore libero per dispositivo e riceve tramite l'APIC locale.

### Più processori

Il firmware avvia solo il primo processore. Il kernel trova gli altri
nella tabella ACPI MADT e li sveglia con INIT e SIPI: partono in modo
reale a `0x8000`, dove un piccolo trampolino passa direttamente al modo a
64 bit e salta nel kernel. Ognuno ha la sua GDT con TSS, il suo timer
(l'APIC locale, a 1 kHz) e un thread di inattività; i suoi dati (la pila
del kernel per `syscall`, il numero del processore) si trovano tramite la
base di GS.

La coda dei thread pronti è una sola, e ogni processore ci prende il
prossimo thread. I thread dei programmi restano sul primo processore, così
il loro spazio di indirizzi non è mai attivo altrove. Quando il kernel
toglie una pagina della sua metà (la pila di un thread finito), chiede agli
altri processori di svuotare il TLB con un'interruzione e aspetta che lo
abbiano fatto prima di riusare la memoria.

### File system: JustFS

```
blocco 0             superblocco (etichetta, dimensioni, posizione delle aree)
bitmap               un bit per blocco
tabella dei nodi     nodi da 128 byte (il nodo 1 è la radice)
dati                 contenuto di file e cartelle
```

- Blocchi da 4 KiB.
- Ogni nodo descrive il contenuto con fino a 11 extent nel nodo, più 512 in
  un blocco indiretto.
- Le cartelle sono elenchi di voci da 64 byte; i nomi arrivano a 56 byte e
  non distinguono maiuscole e minuscole.
- Un collegamento simbolico è un nodo il cui contenuto è il percorso a cui
  punta: la ricerca di un percorso lo segue (fino a 40 collegamenti), da
  radice del volume se il percorso è assoluto, dalla sua cartella se è
  relativo.
- `check` verifica la coerenza tra bitmap, nodi e cartelle.

La stessa libreria (`system/libs/justfs`) serve al kernel e ad `justtool`,
che così crea e modifica i volumi dal computer di sviluppo.

All'avvio ogni partizione JustFS viene montata. La prima con etichetta
"System" diventa `sys:`, le altre prendono il nome dalla loro etichetta.

### File system di altri sistemi: FAT, exFAT, NTFS

Le chiavette, le schede di memoria e i dischi di Windows si montano da soli
come gli altri volumi, con il nome della loro etichetta (`chiavetta:`,
`disco-windows:`); `vol` nel Terminale mostra il tipo di ognuno. Il kernel
vede ogni file system attraverso il tratto `FileSystem` di `justfs`
(nodi, letture, scritture, cartelle, nomi): JustFS lo implementa, e così
le due librerie che seguono.

- **`justfat`**: FAT12, FAT16, FAT32 ed exFAT, in lettura e scrittura. Nomi
  lunghi (LFN) con i nomi corti alla maniera di Windows (`NOMELU~1.TXT`) e
  le minuscole dei nomi corti (NT), il FSInfo di FAT32; per exFAT la bitmap,
  la tabella delle maiuscole, l'hash dei nomi, la somma di controllo di ogni
  gruppo di voci, i file contigui senza catena nella FAT. I nomi si
  confrontano senza distinguere le maiuscole, come fa Windows. Le immagini
  di prova le fanno `mkfs.fat`, `mkfs.exfat` e mtools
  (`system/libs/justfat/tests/make-images.sh`), e dopo le scritture di
  justOS `fsck.fat` e `fsck.exfat` non devono trovare nulla.
- **`justntfs`**: NTFS. Si legge: record della MFT con le sequenze di
  aggiornamento, liste di attributi in altri record, dati in run e file
  sparsi, file compressi da Windows (LZNT1), cartelle come B+tree di nomi
  (`$I30`), la tabella `$UpCase`, etichetta e spazio libero dalla
  `$Bitmap`. Si scrive (`mount_rw`, come fa ntfs-3g su Linux) solo un
  volume che Windows ha chiuso bene: versione 3.1, non segnato «sporco»,
  non ibernato («avvio rapido», `hiberfil.sys`) e con il journal
  (`$LogFile`) vuoto; altrimenti resta in sola lettura e il kernel dice
  perché. Alla prima modifica il journal si svuota (tutto 0xFF, che dice a
  Windows di ricominciarlo) e il volume si segna sporco fino al `sync`: se
  si spegne a metà, Windows lo controlla. File modificati, allungati,
  accorciati, creati, eliminati e rinominati; cartelle create ed eliminate,
  con l'indice ricostruito come B-tree in blocchi `INDX`; la MFT cresce
  quando è piena, e i primi record si copiano in `$MFTMirr`. I nomi che non
  sono 8.3 vanno nello spazio POSIX, come li scrive ntfs-3g (un nome Win32
  vuole il suo nome DOS accanto). Restano come sono i file compressi,
  cifrati o sparsi e quelli i cui attributi stanno in più record (si
  possono leggere e copiare). Dopo le scritture di justOS `ntfsfix -n`
  non trova nulla e ntfs-3g legge, modifica ed elimina quello che justOS ha
  scritto (`tests/write.rs`, con `NTFS_OUT=` lascia le immagini).

Questi file system contano in settori, e una partizione può finire a metà
di un blocco da 4 KiB: per loro `DiskBlocks::whole` conta anche l'ultimo
blocco, legge zeri oltre la fine e non scrive lì. La partizione EFI non si
monta (è del firmware e dei loader). `make test-windisks` prova tutto in
QEMU con una chiavetta FAT16, una scheda exFAT e un disco NTFS su USB, e
poi controlla le scritture con `fsck.fat`, `fsck.exfat` e `ntfsfix`.

### Programmi

Ogni processo ha la sua tabella delle pagine: la metà alta è condivisa con
il kernel, la metà bassa è sua. Il programma gira in ring 3 e chiama il
kernel con `int 0x80`. Il kernel controlla ogni puntatore che riceve. Un
errore del programma (page fault, istruzione non valida...) termina solo
quel processo e ne libera la memoria. L'elenco delle chiamate è in
[programmi.md](programmi.md).

Ogni thread porta con sé, oltre ai registri, le basi dei segmenti FS e GS e
lo stato dei registri vettoriali; FS e GS servono alla memoria locale del
thread, che i programmi C e C++ usano di continuo. Il kernel abilita SSE
all'avvio (`arch::cpu::enable_sse`), così le istruzioni SSE dei programmi
comuni non sollevano un'eccezione, e, se il processore ha XSAVE, anche AVX
(e AVX-512 quando c'è): accende CR4.OSXSAVE e mette in XCR0 i componenti
che il processore supporta. Lo stato si salva a ogni cambio di contesto con
`xsaveopt` (o `xsave`) e si ripristina con `xrstor`, in un'area per thread
grande quanto dice CPUID; senza XSAVE con `fxsave`/`fxrstor`, 512 byte. Il
gestore di un segnale trova lo stato nel suo frame come su Linux (l'area
XSAVE con i numeri magici `FP_XSTATE_MAGIC1`/`2`), e lo stato che lascia lì
è quello che il programma ritrova.

### Programmi Linux e Windows

Oltre ai programmi nativi, il kernel riconosce altri due tipi di eseguibile
dal loro contenuto. Un ELF che non è un `.app` è un **programma Linux**:
`linux/` lo carica (ET_EXEC o PIE, con stack iniziale e vettore ausiliario;
se chiede un caricatore dinamico, carica anche quello e parte da lì) e serve le chiamate di sistema Linux che arrivano sull'istruzione
`syscall` (`arch/syscall.rs`), traducendole nelle operazioni di justOS. Un file
che inizia con `MZ` è un **programma Windows**: il kernel avvia `winrun`, un
normale programma di justOS che carica il `.exe`, risolve le importazioni verso
un `kernel32`/`msvcrt` scritti da zero e salta al punto d'ingresso. I
dettagli, e cosa è gestito, sono in [compat.md](compat.md).
