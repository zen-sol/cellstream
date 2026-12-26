## 3. Specifiche di riferimento

Nessun ostacolo legale: Microsoft Open Specification Promise per [MS-*] e OOXML, OASIS "RF on Limited Terms" per ODF ([Specifiche pubbliche dei File Format e loro termini legali](https://github.com/zen-sol/cellstream/issues/2); capitoli utili per la v1 in [research/format-specs.md](https://github.com/zen-sol/cellstream/blob/research/format-specs/research/format-specs.md)).

| File Format | Specifica | Note |
|---|---|---|
| xlsx | ECMA-376 5ª edizione: Parte 1 (2016), Parte 2 OPC (2021), **Parte 4 Transitional** | [MS-OI29500] rev. 25.0 e [MS-XLSX] rev. 30.0 per il comportamento di Office, compresa la tabella delle "future function" (`_xlfn.`); [MS-OFFCRYPTO] rev. 14.0 per i file cifrati, anche xls (§9.5) |
| xls | [MS-XLS] rev. 12.2, [MS-CFB] rev. 13.0 | [MS-OSHARED] per `FilePointer`; [MS-OLEPS] per `SummaryInformation` |
| ods | OASIS ODF 1.4 | si scrive 1.4, si legge 1.2–1.4; OpenFormula è la Parte 4; XML Encryption 1.0 e 1.1 del W3C, che ODF cita, per i file cifrati (§9.5) |
| csv | RFC 4180 | encoding da WHATWG Encoding Standard |

Fonti secondarie ammesse come documentazione, citate e mai sopra ciò che scrive Excel: la documentazione del formato Excel di OpenOffice.org e l'"Excel 97 Developer's Kit" di Microsoft Press ([Classi degli operandi Ptg nel compilatore xls](https://github.com/zen-sol/cellstream/issues/98)).

Per Style e larghezze: [research/style-specs.md](https://github.com/zen-sol/cellstream/blob/research/style-specs/research/style-specs.md). Stranezze reali dei file, con le fonti: [research/format-quirks.md](https://github.com/zen-sol/cellstream/blob/research/format-quirks/research/format-quirks.md).
