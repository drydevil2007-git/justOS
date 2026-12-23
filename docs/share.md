# JustShare in justOS

JustShare è dentro il sistema, come AirDrop: i computer con justOS e i
telefoni con l'app JustShare sulla stessa rete si vedono da soli, e ognuno
può mandare agli altri file e testi. Chi riceve vede chi manda, cosa, e un
codice di sei cifre; accetta o rifiuta. I file finiscono in Scaricati, il
testo negli appunti.

## Come si usa

- **File** → tasto destro su uno o più file → **Condividi**: si apre
  JustShare con i file pronti; un clic su un dispositivo li manda.
- **JustShare** (nel launcher): i dispositivi vicini, un cerchio ciascuno,
  con un anello che si riempie mentre i file vanno. Senza file scelti, un
  clic su un dispositivo apre il selettore. L'interruttore in alto nasconde
  il computer agli altri (e rifiuta ciò che arriva).
- Quando arriva qualcosa: una finestra con chi manda, i file, il codice e
  **Accetta** / **Rifiuta**. Il codice è lo stesso sull'altro dispositivo
  se nessuno sta in mezzo.
- **Cartelle**: si condividono come i file; arrivano in Scaricati con la
  stessa struttura (al più 1000 file, 16 livelli). Se c'è già una cartella
  con quel nome, la nuova diventa "Nome (2)".
- Un trasferimento in corso (in uscita o in arrivo) si ferma con la **x**
  accanto alla sua riga.
- Se la connessione cade a metà, il pezzo arrivato resta in
  `/system/share-parts`: quando lo stesso dispositivo rimanda lo stesso
  file (stesso nome e dimensione), si riparte da lì. Un trasferimento
  annullato invece non lascia niente.
- Nel terminale: `share` (stato e vicini), `share send <dispositivo|ip> <file>`,
  `share text <dispositivo|ip> <testo>`, `share accept`, `share decline`,
  `share on|off`.
- Da Linux, macOS o Windows con Python: `tools/share/justshare.py`
  (`list`, `send`, `text`, `receive`).

Limiti, contro chi esagera: al massimo quattro trasferimenti in arrivo
insieme (gli altri sono chiusi subito) e tre domande in attesa; ciò che non
entra nel disco (con 64 MiB di margine) è rifiutato senza chiedere, con una
notifica.

Il servizio è `system/kernel/src/share/mod.rs`, la finestra e il popup
`system/kernel/src/gui/apps/share.rs`.

## Il protocollo

**Scoperta.** Datagrammi UDP alla porta 47810. Chi cerca manda in
broadcast `JUSTSHARE? {json}`; chi è visibile risponde a chi ha chiesto con
`JUSTSHARE {json}`. Il JSON: `id` (esadecimale, stabile), `name`, `kind`
(`"pc"` o `"phone"`), `ver` (1), `port` (nella risposta; 47811) e
`hidden: true` per chi cerca senza farsi vedere. justOS chiede ogni 3
secondi mentre la finestra è aperta; un dispositivo non sentito da 12
secondi sparisce.

**Connessione.** TCP alla porta 47811; chi manda si connette. Ogni messaggio
è un frame: lunghezza a 32 bit big-endian, poi il corpo (al più 1 MiB +
32): un byte di tipo e il contenuto.

1. `H` (HELLO), in chiaro, prima chi si connette poi l'altro: JSON con
   `id`, `name`, `kind`, `ver` e `key`, la chiave pubblica X25519 in
   esadecimale (64 caratteri).
2. Le chiavi: `shared = X25519(mia privata, sua pubblica)`, `cpub` e `spub`
   le chiavi pubbliche di chi si connette e di chi accetta;
   `c2s = SHA-256("justshare c2s" ‖ shared ‖ cpub ‖ spub)`,
   `s2c = SHA-256("justshare s2c" ‖ shared ‖ cpub ‖ spub)`.
   Il codice: i primi 4 byte di `SHA-256("justshare code" ‖ cpub ‖ spub)`
   come intero big-endian, modulo 1 000 000.
3. Da qui ogni corpo è cifrato con ChaCha20-Poly1305 (RFC 8439, senza AAD,
   il tag in coda): chiave `c2s` da chi si connette, `s2c` dall'altro;
   nonce = 4 byte a zero ‖ contatore a 64 bit big-endian, da 0, uno per
   direzione.
4. `O` (OFFER): `{"files":[{"name":..,"size":..}], "text":"...", "resume":true}`
   (`text` facoltativo, al più 64 KiB). Un nome con `/` è un file dentro una
   cartella (`Vacanze/mare/1.jpg`); `..` e nomi assoluti sono scartati.
   `resume` dice che chi manda sa ripartire da metà.
5. `A` (ACCEPT) o `R` (REJECT), entro due minuti. Se l'offerta aveva
   `resume`, ACCEPT porta `{"from":[n, ...]}`: per ogni file, da quale byte
   mandarlo (0 = tutto). Chi riceve ritrova i pezzi dall'id di chi manda,
   dal nome e dalla dimensione.
6. `F` (DATA): i byte dei file, uno dopo l'altro nell'ordine dell'offerta,
   ognuno dal suo `from`, a pezzi di al più 64 KiB; le dimensioni dicono
   dove finisce ognuno.
7. `E` (END), a cui risponde `D` (DONE, `{"ok":true}`).

`C` (CANCEL), in qualsiasi momento e da tutte e due le parti, interrompe:
chi riceve cancella i file a metà (anche quelli che si potevano riprendere).
