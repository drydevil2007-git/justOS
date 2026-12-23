# Widget delle app

Un'app di justOS può avere un widget sulla scrivania, accanto a Calendario,
Sistema e agli altri. L'app non disegna niente: scrive cosa mostrare in un
file, e il desktop lo disegna con lo stile del sistema, nelle tre misure
(piccola, media, grande), con il tema chiaro o scuro.

- Il widget compare in **Modifica i widget → Aggiungi widget**, con l'icona,
  il nome e il colore dell'app, appena il file esiste.
- Quando l'app riscrive il file, il widget si aggiorna entro due secondi.
- Un clic sul widget apre l'app.
- Se l'app cancella il file, il widget sparisce dalla galleria. Uno già sulla
  scrivania dice che l'app non lo mostra più, finché l'utente non lo toglie.

Il codice dell'app non gira dentro il desktop, e il file sta nella cartella
dell'app (la sua sandbox): nessun permesso in più.

## Da un programma in Rust

```rust
use justrt::widget::Widget;

Widget::new("Meteo")
    .icon("cloud-sun")          // un'icona di lucide.dev
    .accent(0xFF9F0A)           // il colore dell'app, 0xRRGGBB
    .value("21°")               // il testo grande
    .caption("Roma, sereno")
    .progress(0.4)              // una barra, da 0.0 a 1.0
    .line("Domani", "18°")      // fino a 6 righe: testo e dettaglio
    .line("Dopodomani", "16°")
    .publish()?;

// per toglierlo:
justrt::widget::remove()?;
```

Un esempio che funziona: `hello --widget` (`system/apps/hello`) scrive un
widget con la data e quanto manca alla fine dell'anno.

## Il file

`sys:/home/.apps/<app_id>/widget.json` (`justrt::app::data_file("widget.json")`),
al massimo 16 KiB:

```json
{
  "title": "Meteo",
  "icon": "cloud-sun",
  "accent": "#FF9F0A",
  "value": "21°",
  "caption": "Roma, sereno",
  "progress": 0.4,
  "lines": [
    { "text": "Domani", "detail": "18°" },
    "Vento debole"
  ]
}
```

| campo | cosa | se manca |
|---|---|---|
| `title` | il nome sopra il widget | il nome dell'app |
| `icon` | un nome di [lucide.dev](https://lucide.dev) | `app-window` |
| `accent` | `#RRGGBB`: l'icona, la barra, i dettagli | blu |
| `value` | il testo grande | niente |
| `caption` | la riga sotto il valore | niente |
| `progress` | una barra da 0 a 1 | nessuna barra |
| `lines` | fino a 6 righe: `{"text","detail"}` o solo un testo | nessuna riga |

I testi oltre gli 80 caratteri vengono tagliati, e quelli che non entrano
finiscono con "…". Non vengono tradotti: l'app li scrive già nella lingua
dell'utente (`LANG`, o le impostazioni).

## Come si vede

- **Piccolo** (1×1): titolo, valore, didascalia, barra.
- **Medio** (2×1): a sinistra come il piccolo, a destra le righe.
- **Grande** (2×2): tutto in colonna, le righe sotto la barra.

## Nel sistema

- Desktop: `system/kernel/src/gui/desktop/appwidget.rs` (legge i file) e
  `widgets.rs` (`app_body`, la galleria, il clic).
- Modello: `Kind::App(app_id)` in `system/libs/justshell/src/widgets.rs`;
  nella disposizione salvata si chiama `app=<app_id>`.
- Libreria: `system/libs/justrt/src/widget.rs`.
