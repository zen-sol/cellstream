# Fixture convertite da LibreOffice

Ogni xlsx di [`../excel/`](../excel/README.md) convertita in ods da LibreOffice headless, con lo stesso nome. Danno il dialetto ods di LibreOffice (stili con nome ed ereditarietà, data style, `ORG.OPENOFFICE.*`), diverso da quello degli ods salvati da Excel; l'oracolo del lettore le rilegge contro l'xlsx d'origine (spec §12, [Grilling della Fase 6](https://github.com/zen-sol/cellstream/issues/348), Q16). Gli xlsx sono file nostri, quindi anche le conversioni si committano.

## Come si rigenerano

```sh
CELLSTREAM_SOFFICE="C:/Program Files/LibreOffice/program/soffice.exe" cargo xtask libreoffice fixtures
# oppure solo alcune fixture, per nome senza .xlsx:
CELLSTREAM_SOFFICE=... cargo xtask libreoffice fixtures values styles
```

Il comando converte una xlsx alla volta (due `soffice` si contendono il profilo) con un profilo proprio in `target/libreoffice-fixtures/`, lo stesso di `cargo xtask corpus compare`: lingua en-US e **nessun ricalcolo all'apertura** (`OOXMLRecalcMode`), così ogni Formula tiene il Cached Result dell'xlsx e l'oracolo confronta il formato, non il motore di calcolo di LibreOffice (decisione dell'utente, [#357](https://github.com/zen-sol/cellstream/issues/357) 6.3). Alla fine elenca i file non convertiti.

Rigenerare cambia i byte (LibreOffice registra date e versione in `meta.xml`): si rigenera solo per una fixture nuova o per un'altra versione di LibreOffice, e in quel caso si rigenerano tutte.

## Generazione

Il 2026-11-29 con LibreOffice 26.8.3.1 (build `861effc5289d539f15c4c18d1ba8579ffd78728b`, Windows x86-64; la versione è anche in `meta:generator` di ogni `meta.xml`), da `main` a `0588803`: 36 ods su 37 xlsx.

Non convertita: `protection-encrypted.xlsx`, cifrata con password; LibreOffice headless esce con il codice 1.

## Fatti

- **Larghezze delle colonne**: LibreOffice non tiene i pixel di Excel. Converte la larghezza dell'xlsx con le sue metriche e scrive `style:column-width` in pollici a 4 decimali, più larga dal 5% circa: in `column-widths-calibri11.ods` le colonne A–J da 0, 6, 12, 19, 64, 75, 114, 355, 705 e 1790 px diventano 0, 6, 13, 20, 64, 79, 121, 375, 745 e 1790 px (l'ultima oltre 255 caratteri, `19.711in`). L'oracolo delle larghezze vale quindi per gli ods di Excel, non per questi ([#357](https://github.com/zen-sol/cellstream/issues/357) 6.14).
