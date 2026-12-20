<h1>
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/cellstream-logo-dark.svg">
    <img src="assets/cellstream-logo-light.svg" alt="cellstream" width="420">
  </picture>
</h1>

[English](README.md)

Lettura e scrittura in streaming di fogli di calcolo **csv, xls, xlsx e ods**, con memoria bassa che non cresce con la dimensione del file. Un Core in Rust e un'estensione PHP nativa.

> **Stato**: lavori in corso, non ancora pubblicato. Il Core Rust e il Binding PHP leggono e scrivono tutti e quattro i formati. È in corso la revisione dell'API; il primo rilascio (0.x) arriva dopo, con un secondo giro di benchmark e fuzzing. Fino ad allora l'API può cambiare.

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

## Prestazioni

Misurate da PHP 8.3, attraverso il Binding, su dati misti (interi, decimali, stringhe, Bool e date) in 20 colonne. Ogni misura ha un processo suo, e una lettura tocca ogni Value.

**Tempo**, in secondi: la mediana di 5 ripetizioni su 100.000 righe (65.536 per xls).

| | cellstream | Confronto | |
|---|---:|---|---:|
| xlsx, lettura | **2,58** | OpenSpout 11,79 | 4,6× più veloce |
| xlsx, scrittura | **2,58** | OpenSpout 10,64 | 4,1× più veloce |
| ods, lettura | **4,86** | OpenSpout 5,80 | 1,2× più veloce |
| ods, scrittura | **2,07** | OpenSpout 11,13 | 5,4× più veloce |
| xls, lettura | **4,73** | PhpSpreadsheet 9,63 | 2,0× più veloce |
| xls, scrittura | **0,93** | PhpSpreadsheet 24,86 | 27× più veloce |
| csv, lettura | **0,31** | `fgetcsv` 0,74 | 2,4× più veloce |
| csv, scrittura | **1,27** | `fputcsv` 1,29 | 1,0× più veloce |

**Memoria**, in MiB: il picco di RSS del processo, al netto di uno script PHP vuoto, su 1.000 righe e su 1.048.576 righe (65.536 per xls, il limite del formato).

| | cellstream, 1.000 righe | cellstream, tutte le righe | Confronto, tutte le righe |
|---|---:|---:|---|
| xlsx, lettura | 2,7 | **6,8** | OpenSpout 3,7 |
| xlsx, scrittura | 3,0 | **5,7** | OpenSpout 1,9 |
| ods, lettura | 2,4 | **2,4** | OpenSpout 1,7 |
| ods, scrittura | 2,7 | **2,7** | OpenSpout 1,8 |
| xls, lettura | 2,4 | **6,6** | PhpSpreadsheet 838 |
| xls, scrittura | 2,8 | **5,7** | PhpSpreadsheet 800 |
| csv, lettura | 1,9 | **1,9** | `fgetcsv` 0,4 |
| csv, scrittura | 1,9 | **2,0** | `fputcsv` 0,4 |

Anche OpenSpout e le funzioni csv di PHP lavorano in streaming, e usano meno memoria. In xlsx e xls, i file con molte stringhe distinte occupano fino a 4 MiB in più per tenerle o deduplicarle, e il resto va in un file temporaneo: è gran parte della differenza fra le due colonne di cellstream.

Valori del 20 dicembre 2026, su una sola macchina (Ubuntu 24.04 in WSL2, PHP 8.3.37), con cellstream prima della 0.1.0, OpenSpout 4.33.0 e PhpSpreadsheet 5.12.0. Il [metodo](docs/spec/v1/11-obiettivi-misurabili.md), il [codice](bench/) e i [risultati grezzi](bench/results/) sono nel repository.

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

L'estensione PHP funziona, ma non ha ancora pacchetti da installare. Per ora si compila e si prova su Linux, con PHP 8.3 e 8.5; il primo rilascio punta a PHP 8.3, 8.4 e 8.5, NTS e ZTS, su Linux, macOS e Windows. La sua API è descritta in [§7 della spec](docs/spec/v1/07-api-php.md).

## Fuori perimetro

Modifica di un file esistente, grafici e immagini, tabelle pivot, macro, motore di calcolo, file cifrati (riconosciuti e rifiutati), xlsb, fods, xlsx Strict, Rich Text. L'elenco completo, con il motivo, è nelle issue con l'etichetta [`futuro`](https://github.com/zen-sol/cellstream/issues?q=is%3Aissue+label%3Afuturo).

## Documentazione e contributi

La [spec](docs/spec/v1.md), le [decisioni architetturali](docs/adr/), il [glossario](GLOSSARY.md) e le [regole per contribuire](CONTRIBUTING.md) sono in italiano. Codice, doc comment e commit sono in inglese.

## Licenza

A scelta fra [Apache License, Version 2.0](LICENSE-APACHE) e [licenza MIT](LICENSE-MIT).
