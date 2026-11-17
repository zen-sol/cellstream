# Implementazione clean-room della logica dei fogli di calcolo

Tutta la logica specifica dei fogli di calcolo (lettura e scrittura di csv, xls, xlsx, ods) è scritta da zero, partendo solo dalle specifiche pubbliche: ECMA-376 / ISO 29500 per xlsx, [MS-XLS] e [MS-CFB] di Microsoft per xls, OASIS ODF per ods, RFC 4180 per csv. Non dipendiamo da crate esistenti per i fogli di calcolo, come calamine o rust_xlsxwriter. Le loro licenze lo consentirebbero, ma il progetto deve restare al riparo da qualunque accusa di copia o derivazione, e una volta letto quel codice l'indipendenza non si può più dimostrare.

## Regole

- **Ammesso**: le specifiche pubbliche; le issue, i changelog, la documentazione e le API pubbliche di altri progetti; i loro file di test usati come corpus, nel rispetto delle rispettive licenze; altre librerie usate come oracoli a scatola chiusa nei test (un file prodotto da loro viene letto da noi e viceversa).
- **Mai ammesso**: leggere il codice sorgente di altre implementazioni di fogli di calcolo (calamine, rust_xlsxwriter, PhpSpreadsheet, OpenSpout, LibreOffice, xlrd e simili). Il divieto non scade quando il nostro codice inizia a funzionare. Vale anche per il loro **codice di test**: dei corpus si prendono solo i file, mai le asserzioni né i valori attesi scritti nei loro test. I valori attesi li ricaviamo noi, da un oracolo a scatola chiusa.
- **Mattoni generici**: ZIP/deflate, parsing XML e il container CFB/OLE2 possono venire da crate esterne, perché non contengono logica dei fogli di calcolo.

## Considered Options

- *Binding sopra calamine e rust_xlsxwriter*: molto più veloce da realizzare, ma lascia il progetto esposto alle accuse di derivazione che vogliamo evitare. Inoltre nessuna delle due scrive xls né ods.
