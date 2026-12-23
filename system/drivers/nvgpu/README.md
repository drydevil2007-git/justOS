# nvgpu

Driver per le schede video NVIDIA, da Kepler (GeForce GTX 600) a Blackwell
(GeForce RTX 50). Accende i monitor fino ad Ampere (RTX 30); non fa ancora
eseguire comandi alla GPU.

**Mai provato su una scheda vera.** I test girano su una scheda simulata
(`src/fake.rs`), scritta anche lei dalle fonti di nouveau: se una fonte è
stata capita male, può sbagliare allo stesso modo del driver.

## Cosa fa

1. Legge i registri PMC_BOOT_0 e PMC_BOOT_42 e ne ricava famiglia, nome in
   codice (per esempio AD104) e revisione, con la tabella di nouveau.
2. Tiene lo schermo che il firmware ha acceso, col nome vero della scheda.
3. Controlla che la GPU sia sveglia: motori fuori dal reset (PMC_ENABLE) e
   orologio PTIMER che avanza.
4. Da Kepler ad Ampere, trova i monitor e ne imposta la risoluzione.

Ogni passo scrive `nvgpu stage N` nel registro di sistema; i monitor
scrivono `nvgpu display`.

| Generazione | Schede | Monitor |
| --- | --- | --- |
| Kepler, Maxwell, Pascal | GTX 600 – GTX 10 | motore EVO (`evo.rs`) |
| Volta, Turing, Ampere | GTX 16, RTX 20, RTX 30 | motore NVDisplay (`nvd.rs`) |
| Ada, Blackwell | RTX 40, RTX 50 | solo lo schermo del firmware |

## I pezzi

| File | Cosa contiene |
| --- | --- |
| `chip.rs` | famiglie e nomi in codice |
| `regs.rs` | registri, memoria video, lettura del BIOS video |
| `vbios.rs`, `init.rs` | tabelle del BIOS video e interprete dei suoi script |
| `bus.rs`, `monitor.rs` | I2C, AUX, GPIO; lettura dell'EDID |
| `dp.rs`, `sor.rs`, `pll.rs` | link DisplayPort, uscite digitali e suono verso il monitor, clock dei pixel |
| `nvd.rs`, `evo.rs` | i due motori video |
| `card.rs` | quali monitor ci sono e come accenderli |
| `hub.rs` | più monitor su una presa DisplayPort |
| `heads.rs` | il collegamento col kernel |

Le fonti sono i file di nouveau con licenza MIT.

NVIDIA ha centinaia di id PCI: il manifest usa la regola
`pci-vendor 10de 03`, che prende ogni scheda video NVIDIA (e non l'audio
HDMI della stessa scheda).

## Più monitor su una presa

Un hub, un dock o una fila di monitor DisplayPort (MST, `src/hub.rs`): si
accendono tutti, uno per testa (al massimo quattro in tutto), ognuno col suo
suono. I messaggi per l'hub sono quelli di `intelgpu` (`mst.rs`). Un hub con un
monitor solo resta un collegamento normale. Provato solo con un hub e una
scheda finti.

## Cosa manca

- Più monitor su una presa con le schede Volta (Titan V): i registri non sono
  in nessuna fonte pubblica. L'hub lì vale come un monitor solo.
- L'accelerazione (Mesa nvk) su tutte le generazioni. Da Turing in poi vuole
  il firmware GSP di NVIDIA, prima i firmware dei motori grafici.
- I monitor da Ada in poi, che passano dallo stesso firmware GSP.
- VGA, LVDS, audio sui monitor accesi dal firmware,
  luminosità dei pannelli, puntatore disegnato dalla scheda.
- HDMI oltre 297 MHz (4K a 60 Hz) prima della seconda Maxwell (GTX 900): la
  scheda non ci arriva.
