<h1>
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/cellstream-logo-dark.svg">
    <img src="assets/cellstream-logo-light.svg" alt="cellstream" width="420">
  </picture>
</h1>

[English](README.md)

Lettura e scrittura in streaming di fogli di calcolo **csv, xls, xlsx e ods**, con memoria bassa che non cresce con la dimensione del file. Un Core in Rust e, a seguire, un'estensione PHP nativa.

> **Stato**: lavori in corso, non ancora pubblicato. Il Core Rust legge e scrive tutti e quattro i formati; il Binding PHP è la prossima fase. Il primo rilascio (0.x) arriva dopo il Binding PHP, la fase di analisi e la revisione dell'API. Fino ad allora l'API può cambiare.

## Perché cellstream

- **Streaming in entrambe le direzioni**: le righe si leggono e si scrivono una alla volta. Nessuna struttura cresce con il numero di righe: ciò che può crescere con il file è contato in un Memory Budget, e le stringhe condivise, quando lo raggiungono, si riversano in file temporanei anonimi.
- **Quattro formati, in lettura e in scrittura**, dietro un'unica API:

  | Formato | Lettura | Scrittura |
  |---|---|---|
  | csv (RFC 4180 e dialetto di Excel) | sì | sì |
  | xlsx (OOXML Transitional) | sì, anche xlsm (le macro si ignorano) | sì |
  | xls (BIFF8) | sì | **sì** |
  | ods (ODF 1.2–1.4) | sì | sì (ODF 1.4) |

- **Scrittura di xls** in streaming, per i sistemi che chiedono ancora il vecchio formato.
- **Non solo valori**: Formule con il risultato in cache, tradotte fra i dialetti di Excel e di OpenFormula; il nucleo comune degli Style e dei Number Format; celle unite; larghezza delle colonne; proprietà standard del documento; più Sheet per Workbook.
- **Robusto sui file ostili**: nessun conteggio dichiarato dal file è affidabile, un input malformato dà un errore e mai un panic, e la crate vieta il codice `unsafe`.
- **Clean-room**: scritto solo dalle specifiche pubbliche (ECMA-376, ODF 1.4, [MS-XLS] e i documenti Microsoft collegati) e verificato su file salvati da Excel desktop e da LibreOffice.

## Rust

Non ancora su crates.io. Fino ad allora, come dipendenza git (Rust 1.100 o successivo):

```toml
[dependencies]
cellstream = { git = "https://github.com/zen-sol/cellstream" }
```

```rust
use cellstream::{CellInput, ReadOptions, WriteOptions, create_path, open_path};

fn main() -> cellstream::Result<()> {
    // Lettura: il formato si riconosce dal contenuto, una riga alla volta.
    let mut reader = open_path("input.xlsx", ReadOptions::default())?;
    reader.select_sheet(0)?;
    while let Some(row) = reader.next_row()? {
        for (column, cell) in row.cells() {
            println!("riga {} colonna {column}: {:?}", row.index(), cell.value());
        }
    }

    // Scrittura: il formato viene dall'estensione.
    let mut writer = create_path("report.xls", WriteOptions::default())?;
    writer.start_sheet("Report", &[])?;
    writer.add_row(0, [(0, CellInput::new("Totale")), (1, CellInput::new(6.0).with_formula("=SUM(B2:B4)"))], None)?;
    writer.finish()?;
    Ok(())
}
```

Righe e colonne partono da 0. `finish()` è obbligatorio: senza, l'output si scarta.

## PHP

L'estensione PHP (PHP 8.3, 8.4 e 8.5, NTS e ZTS; Linux, macOS e Windows) è la prossima fase. La sua API è già definita in [§7 della spec](docs/spec/v1/07-api-php.md).

## Fuori perimetro

Modifica di un file esistente, grafici e immagini, tabelle pivot, macro, motore di calcolo, file cifrati (riconosciuti e rifiutati), xlsb, fods, xlsx Strict, Rich Text. L'elenco completo, con il motivo, è nelle issue con l'etichetta [`futuro`](https://github.com/zen-sol/cellstream/issues?q=is%3Aissue+label%3Afuturo).

## Documentazione e contributi

La [spec](docs/spec/v1.md), le [decisioni architetturali](docs/adr/), il [glossario](GLOSSARY.md) e le [regole per contribuire](CONTRIBUTING.md) sono in italiano. Codice, doc comment e commit sono in inglese.

## Licenza

A scelta fra [Apache License, Version 2.0](LICENSE-APACHE) e [licenza MIT](LICENSE-MIT).
