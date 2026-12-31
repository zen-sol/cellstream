## 15. Ordine di implementazione

Il criterio è uno: **prima ciò che ha il rischio Excel più alto**, cioè ciò che solo Excel desktop può verificare. Le altre parti hanno oracoli automatici (LibreOffice, PhpSpreadsheet, validator, fixture).

### Fase 0: fondamenta

1. Workspace, `rust-toolchain.toml`, `[workspace.lints]`, `deny.toml`, CI della fase privata, `CONTRIBUTING.md`, `AGENTS.md`, `CLAUDE.md`.
2. Modello condiviso: `Value` e tipi data, `ErrorValue`, `Error`/`ErrorKind`/`Location`, `Style`/`StyleId` con il registro deduplicato, `DocumentProperties`/`Timestamp`, opzioni.
3. Contabilità del Memory Budget, file temporanei anonimi, file fratello con rinomina.

### Fase 1: xls in scrittura (rischio Excel più alto)

4. **Writer CFB** versione 3 con mini-stream, testato sui confini con `cfb`.
5. **`SummaryInformation`** in CodePage 65001: è il primo file da aprire in Excel desktop (Esplora file > Proprietà > Dettagli e File > Informazioni).
6. **Writer BIFF8 minimo**: Globals Substream, `BoundSheet8`, SST con `Continue` ed `ExtSST`, `Index`/`DBCell`, Cell Number/`LabelSst`/`BoolErr`/`Blank`, `ColInfo` con le larghezze, Font/Format/XF/Palette, `MergeCells`, controlli dei limiti.
7. → **Checklist in Excel desktop sugli xls**: apertura senza riparazione, larghezze in pixel uguali alle fixture, colori della palette, celle unite, `cbOffset` di `ExtSST`, Verifica compatibilità.

### Fase 2: xlsx in scrittura

8. Writer xlsx: ZIP in streaming, SST, `styles.xml`, `<cols>`, `<mergeCells>`, `docProps/core.xml`.
9. → **Checklist in Excel desktop sugli xlsx** (larghezze, Style, celle unite, proprietà).

### Fase 3: Formule

10. AST, parser della Canonical Formula Syntax, emettitore xlsx con `_xlfn.`.
11. Compilatore xls con i limiti di [MS-XLS] 2.5.198.104.
12. → **Checklist in Excel desktop sulle Formule** in xlsx e xls (Ctrl+Alt+F9 dà il Cached Result scritto).

Per l'ultima voce delle checklist ("risalvato da Excel, riletto da cellstream") i lettori non servono subito: si fanno risalvare a Excel i file prodotti e li si committa come fixture, da rileggere quando i lettori esistono. Gli ods aperti in Excel non sono prioritari.

### Fase 4: lettori xlsx e xls

13. Deposito delle stringhe con riversamento, riconoscimento delle date dai Number Format, colori del tema.
14. Lettore xlsx (Formule condivise e matrici, tolleranze di §9.1) e lettore xls (decompilatore Ptg).
15. Round-trip `proptest` per xlsx e xls; snapshot del corpus.

La fase comprende tutta l'API di lettura di §6 per xlsx e xls: la facciata `Reader` con `open`/`open_path` e il riconoscimento del formato, `sheets`, `select_sheet`, `next_row`, `column_widths`, `merged_ranges`, `style`, `properties` (compreso `SummaryInformation`), l'adattatore con le righe possedute e l'infrastruttura del corpus (`corpus/manifest.toml`, `xtask`). Il csv e l'ods danno `UnsupportedFormat` fino alle Fasi 5 e 6. Porta nel Core `quick-xml`, `cfb` ed `encoding_rs` (§4.6) ([Grilling della Fase 4](https://github.com/zen-sol/cellstream/issues/171), Q1, Q23).

### Fase 5: csv

16. Lettore e writer csv con tutte le opzioni di §9.4 e la Type Inference.

La fase comprende `csv::Reader`, `csv::Writer`, le varianti `Csv` della facciata e `CsvOptions` in `ReadOptions` e `WriteOptions`. Prima del lettore, una fixture di Excel desktop (csv malformati aperti in Excel e risalvati in xlsx) fa da oracolo delle tolleranze, dei tipi e della riga `sep=`; un caso in cui Excel smentisce §9.4 è una domanda per l'utente, non una correzione della regola. I test sono un round-trip `proptest` con `inferTypes` (una String che sembra un altro tipo si rilegge come quel tipo: perdita ammessa e documentata), i csv salvati da Excel ("CSV UTF-8" e "CSV" in locale italiano), csv-spectrum nel corpus e i test del budget e dei limiti degli indici ([Grilling della Fase 5](https://github.com/zen-sol/cellstream/issues/320), Q1, Q12, Q13, Q16).

### Fase 6: ods

17. Traduttore Number Format ↔ data style, traduzione OpenFormula.
18. Writer ods (temporaneo del corpo, stili automatici) e lettore ods (ripetizioni, §9.0).
19. Matrice di round-trip 4×4 completa.

La fase comprende `ods::Reader`, `ods::Writer` e le varianti `Ods` della facciata, senza opzioni proprie né nuove dipendenze. Prima dei traduttori: il testo di ODF 1.4 e di [MS-OODF3/13/14] e [MS-LCID] in `.specs/`, due fixture di Excel desktop (`function-names`, da cui si genera la tabella dei nomi di funzione di OpenFormula, e `number-formats`), le fixture di LibreOffice e gli ods nel corpus. I test sono gli oracoli del lettore (ods di Excel e di LibreOffice contro il loro xlsx), l'oracolo LibreOffice del writer, il round-trip `proptest` ods → ods, la matrice 4×4 e, a fine fase, una checklist breve in Excel desktop sugli ods scritti, con il file risalvato come fixture ([Grilling della Fase 6](https://github.com/zen-sol/cellstream/issues/348), Q1, Q14–Q19, Q21; tracciamento [Fase 6: ods](https://github.com/zen-sol/cellstream/issues/357)).

### Fase 7: Binding PHP

20. Superficie di §7, eccezioni con `getFile()`/`getLine()` verificati, INI, contatore globale, `E_WARNING`, PHPUnit.
21. Stub scritto a mano, con la forma controllata da `xtask` contro quello generato da `cargo php stubs` (§14).

La fase comprende la superficie di §7 con ext-php-rs `=0.16.5`, il passo `php` di `scripts/check` in WSL e i test PHPUnit su PHP 8.3 e 8.5; la build su Windows resta alla fase pubblica ([Grilling della Fase 7](https://github.com/zen-sol/cellstream/issues/466), Q1, Q19). Il grilling prima della fase (2026-11-30) ha stabilito che né la scrittura agnostica rispetto al formato ([#459](https://github.com/zen-sol/cellstream/issues/459), Fase 11) né la lettura e scrittura in base64 ([#460](https://github.com/zen-sol/cellstream/issues/460)) toccano la forma di §7. La fase comprende la verifica di #460: un test PHPUnit per `data://` in lettura, per `php://filter/write=convert.base64-encode` in scrittura e per `ob_start()` con `php://output` (§7.2).

Le fasi 8–11 seguono la decisione dell'utente alla chiusura della Fase 6 ([ADR 0005](../../adr/0005-0x-release-before-the-v1-plan-ends.md)): prima una 0.x pubblica, poi le perdite di dati e le nuove funzionalità. Le issue `futuro` di ogni fase stanno nella sua milestone di GitHub. Il criterio della Fase 9: con lo stesso file o la stessa chiamata, chi usa la 0.x vedrebbe la stessa informazione rappresentata in un altro modo; recuperare un dato che oggi si perde è invece una correzione della Fase 10.

### Fase 8: analisi, senza rilascio

22. Generatore e runner in `bench/`, misure contro le soglie di §11 e indagine dei risultati, fuzzing dei lettori (cargo-fuzz), revisione della codebase. I risultati diventano issue: i crash del fuzzing si correggono prima del rilascio della 0.x, il resto si smista fra le fasi 9, 10 e 11. Le issue `futuro` di misura, pulizia e infrastruttura dei test sono nella milestone [Fase 8](https://github.com/zen-sol/cellstream/milestone/1).

Il [Grilling della Fase 8](https://github.com/zen-sol/cellstream/issues/519) (2026-12-02) ha stabilito:
- **Dove**: benchmark e fuzzing girano in locale in WSL2 (Ubuntu 24.04); i tempi sono indicativi, quelli che contano sono della seconda analisi (punto 24). Nessuna CI settimanale e nessun job della memoria in CI prima della fase pubblica ([#520](https://github.com/zen-sol/cellstream/issues/520), [#521](https://github.com/zen-sol/cellstream/issues/521)), Q2, Q9.
- **Concorrenti**: OpenSpout (xlsx, ods), PhpSpreadsheet (xls) e `fgetcsv`/`fputcsv` come scatole nere, configurate dalla sola documentazione e fissate nel `composer.lock` di `bench/`; `bench/vendor/` è ignorata da git e un hook ne rifiuta la lettura (clean-room); libxl esclusa, Q3.
- **Correzioni nella fase**: i crash del fuzzing, le soglie di memoria di §11 che falliscono e i bug della revisione della codebase, una PR per caso; le soglie di tempo mancate e il resto diventano issue delle fasi 9, 10 e 11, Q7.
- **Issue della milestone**: si fanno [#462](https://github.com/zen-sol/cellstream/issues/462), [#463](https://github.com/zen-sol/cellstream/issues/463), [#304](https://github.com/zen-sol/cellstream/issues/304), [#446](https://github.com/zen-sol/cellstream/issues/446) e la prova con `lxml` di [#349](https://github.com/zen-sol/cellstream/issues/349); #135, #91, #66, #43, #42, #303 e #73 si misurano e si decidono con l'utente; #470 e #101 vanno nella milestone [Rilascio 0.x](https://github.com/zen-sol/cellstream/milestone/5), #50 e #269 nella Fase 11, Q1, Q12.
- **Revisione della codebase**: l'albero intero, a moduli (xls, xlsx, ods, csv, comuni, Binding, xtask, scripts), per ciò che le review per fase non vedono: duplicazioni fra formati, codice morto, `docs/codice.md` disallineato, nomi fuori dal GLOSSARY, `unsafe` e `unwrap`. Si fa per ultima, Q8.

### Fase 9: issue `futuro` che cambiano l'API

23. Le issue `futuro` che cambiano l'API pubblica del Core o del Binding (nomi, firme, comportamento promesso da §6 e §7), smistate nel grilling prima della Fase 7; dopo il rilascio sarebbero breaking change. Milestone [Fase 9](https://github.com/zen-sol/cellstream/milestone/2).

Il [Grilling della Fase 9](https://github.com/zen-sol/cellstream/issues/736) (2026-12-16) ha stabilito:
- **Cosa entra**: [#691](https://github.com/zen-sol/cellstream/issues/691) (conversione coercitiva degli argomenti, decisione dell'utente anche se accetta di più senza rompere nessuno), [#468](https://github.com/zen-sol/cellstream/issues/468) (`readonly` vero), [#392](https://github.com/zen-sol/cellstream/issues/392) (valori neutri, ogni formato), [#186](https://github.com/zen-sol/cellstream/issues/186) (stringhe di Excel per gli ID), [#172](https://github.com/zen-sol/cellstream/issues/172) (solo l'elenco dei fogli col loro `SheetKind`; le Cell dei macro sheet sono [#737](https://github.com/zen-sol/cellstream/issues/737), Fase 11) e [#265](https://github.com/zen-sol/cellstream/issues/265) (`=A:IV` in xls, con una fixture di Excel prima e la regola decisa con l'utente sui fatti), Q1, Q3–Q7, Q15.
- **Cosa esce**: [#568](https://github.com/zen-sol/cellstream/issues/568) va nella milestone Rilascio 0.x, con la seconda analisi (punto 24); #306, #366, #583 e #579 nella Fase 10; #114, #576, #577, #645 e #472 nella Fase 11, Q2, Q7, Q8.
- **API**: le regole in §5.3 (Q12), §5.3.1 (Q13), §6 (Q14) e §7.2 (Q9–Q11).
- **Divisione**: sotto-parti 9.0–9.8 nell'[issue di tracciamento](https://github.com/zen-sol/cellstream/issues/738): spec, una sessione di fixture di Excel, poi il Core (9.2–9.5), poi il Binding (9.6–9.8), Q16.

### Rilascio della 0.x

24. Seconda analisi: di nuovo benchmark e fuzzing, per misurare l'effetto della Fase 9. Poi i limiti noti nel README (le perdite di dati ancora aperte), la CI della fase pubblica, la checklist del primo rilascio (repo pubblico, PIE, Packagist) e il rilascio di una `0.x` (§13).

Il [Grilling del Rilascio della 0.x](https://github.com/zen-sol/cellstream/issues/754) (2026-12-20) ha stabilito:
- **Seconda analisi**: il protocollo della Fase 8, cioè benchmark in WSL2 col catalogo intero da PHP, `scripts/bench report` contro §11 e `criterion` del Core, con le nuove tabelle al posto di quelle di `docs/performance.md`; fuzzing con una nuova campagna con le regole della prima (fork mode, un target si ferma dopo 10 minuti senza nuova copertura o al tempo massimo della prima campagna, timeout solo se si ripetono), dal corpus locale, ripetuta finché un giro non dà crash nuovi. I crash e le soglie di memoria mancate si correggono prima del rilascio, una PR per caso; le soglie di tempo mancate diventano issue, Q7.
- **Issue della milestone**: entrano [#568](https://github.com/zen-sol/cellstream/issues/568) (heaptrack su csv `wide-5K`) e [#569](https://github.com/zen-sol/cellstream/issues/569) (`perf` sui Reader, ods prima), coi risultati nell'issue: una correzione entra solo se è piccola e la decide l'utente sui fatti, il resto va nella Fase 11, Q1; [#626](https://github.com/zen-sol/cellstream/issues/626), verificata con LibreOffice headless e scritta in §9.3, Q3; [#470](https://github.com/zen-sol/cellstream/issues/470) e poi [#514](https://github.com/zen-sol/cellstream/issues/514), il Binding su Windows, Q4; [#520](https://github.com/zen-sol/cellstream/issues/520) e [#521](https://github.com/zen-sol/cellstream/issues/521) con la CI della fase pubblica, Q5; [#101](https://github.com/zen-sol/cellstream/issues/101) come voce della checklist di ogni rilascio, Q6. #551, #563, #684 e #522 vanno nella Fase 11, Q2, Q5.
- **Windows**: `scripts/windows-php.ps1` scarica PHP 8.3 e 8.5 NTS x64 e il loro devel pack da windows.php.net, fuori dal repo e con lo SHA256 pubblicato, e prende LLVM dall'archivio delle Release di GitHub di llvm-project (§7.3), non con `winget`, che vuole l'elevazione ([#757](https://github.com/zen-sol/cellstream/issues/757) 24.7, decisione dell'utente, 2026-12-21); lo lancia l'agente, e se serve l'elevazione o un permesso viene negato è un `STOP domanda:`. Poi `scripts/check` su Windows comprende il passo `php`; ZTS su Windows si prova solo in CI, Q18, Q19.
- **Rilascio**: CI, versione, pacchetti, issue RC, README e passi dell'utente come in §13, Q8–Q14, Q20–Q25.
- **Divisione**: sotto-parti 24.0–24.21 nell'[issue di tracciamento](https://github.com/zen-sol/cellstream/issues/757), numerate dal punto 24 (`24.K R1` per le correzioni della review), in quest'ordine: spec, seconda analisi, Windows, pacchetti, CI, controllo e apertura del repo, code review, rilascio, retrospettiva. La seconda analisi va prima perché le sue correzioni cambiano il codice, Windows prima della CI perché la CI compila su Windows, la review prima del tag così la 0.1.0 contiene le sue correzioni, Q15–Q17.
- **Fuori dal rilascio**: le soglie di tempo assolute bloccanti su un runner dedicato ([#755](https://github.com/zen-sol/cellstream/issues/755)) e i binari per macOS x86_64 ([#756](https://github.com/zen-sol/cellstream/issues/756)), Fase 11, Q26.

### Fase 10: issue `futuro` sulle perdite di dati

25. Le issue `futuro` in cui un dato si perde o un altro programma lo legge male, come aggiornamenti 0.x. Milestone [Fase 10](https://github.com/zen-sol/cellstream/milestone/3).

Il [Grilling della Fase 10](https://github.com/zen-sol/cellstream/issues/791) (2026-12-22) ha stabilito:
- **Cosa entra**: 28 issue della milestone più [#790](https://github.com/zen-sol/cellstream/issues/790), trovata nel grilling; 12 chiuse (non rappresentabili, senza file reali o smentite dalle prove in Excel) e 7 passate alla Fase 11, D1.
- **Ordine**: prima ciò che dà un valore o una Formula sbagliati senza avviso ([#615](https://github.com/zen-sol/cellstream/issues/615) e [#366](https://github.com/zen-sol/cellstream/issues/366) in testa), per ultimo ciò che non cambia il risultato, D2.
- **Comportamento**: le decisioni sono in §5.2 (D7), §5.3.1 (D6), §9.2 (D9, D10), §9.3 (D4, D5) e §10.4 (D11), ognuna con la sotto-parte che la porta nel codice.
- **Rilasci**: quando pubblicare lo decide l'utente di volta in volta; una versione che aggiunge API o cambia ciò che si legge (#176, #193, #222, #435) è una 0.2.0, altrimenti 0.1.x, D3.
- **Divisione**: gruppi 10.1–10.8 nell'[issue di tracciamento](https://github.com/zen-sol/cellstream/issues/792), una PR per gruppo di 5–8 caselle, con un pre-volo prima di ogni gruppo.

### Fase 11: nuove funzionalità

26. Le issue `futuro` che aggiungono funzionalità, come aggiornamenti 0.x; la `1.0.0` quando l'API è considerata stabile. Milestone [Fase 11](https://github.com/zen-sol/cellstream/milestone/4).

La preparazione con l'utente (2026-12-23 e 2026-12-24) ha stabilito:
- **Scopo**: una fine per ogni issue della milestone. 30 si fanno in gruppi, 3 sono progetti e una è un extra; le altre sono chiuse o rimandate a dopo la 1.0.
- **Gruppi**, nell'ordine in cui si fanno, uno per PR; le decisioni stanno nei capitoli citati, ognuna con la casella che la porta nel codice; finché la casella è aperta, il codice segue ciò che il capitolo dice prima della decisione:

| Gruppo | Issue | Capitoli |
|---|---|---|
| 11.1 Formule | [#113](https://github.com/zen-sol/cellstream/issues/113), [#122](https://github.com/zen-sol/cellstream/issues/122), [#818](https://github.com/zen-sol/cellstream/issues/818), [#799](https://github.com/zen-sol/cellstream/issues/799), [#616](https://github.com/zen-sol/cellstream/issues/616), [#114](https://github.com/zen-sol/cellstream/issues/114) | §5.2, §8, §9.2, §9.3 |
| 11.2 Lingue | [#241](https://github.com/zen-sol/cellstream/issues/241), [#800](https://github.com/zen-sol/cellstream/issues/800), [#810](https://github.com/zen-sol/cellstream/issues/810) | §5.3.1, §9.2, §9.3 |
| 11.3 Formati e stili | [#183](https://github.com/zen-sol/cellstream/issues/183), [#67](https://github.com/zen-sol/cellstream/issues/67), [#40](https://github.com/zen-sol/cellstream/issues/40), [#39](https://github.com/zen-sol/cellstream/issues/39), [#175](https://github.com/zen-sol/cellstream/issues/175), [#812](https://github.com/zen-sol/cellstream/issues/812) | §5.3, §5.3.1, §5.4 |
| 11.4 Proprietà, csv, API | [#47](https://github.com/zen-sol/cellstream/issues/47), [#48](https://github.com/zen-sol/cellstream/issues/48), [#323](https://github.com/zen-sol/cellstream/issues/323), [#469](https://github.com/zen-sol/cellstream/issues/469), [#55](https://github.com/zen-sol/cellstream/issues/55), [#41](https://github.com/zen-sol/cellstream/issues/41) | §5.6, §6, §7.2, §9.4, §13 |
| 11.5 Velocità | [#783](https://github.com/zen-sol/cellstream/issues/783), [#551](https://github.com/zen-sol/cellstream/issues/551), [#826](https://github.com/zen-sol/cellstream/issues/826), [#66](https://github.com/zen-sol/cellstream/issues/66), [#684](https://github.com/zen-sol/cellstream/issues/684), [#833](https://github.com/zen-sol/cellstream/issues/833), [#563](https://github.com/zen-sol/cellstream/issues/563) | §6, §7, §9.2, §9.4 |
| 11.6 Lettura e prove | [#51](https://github.com/zen-sol/cellstream/issues/51), [#50](https://github.com/zen-sol/cellstream/issues/50), [#62](https://github.com/zen-sol/cellstream/issues/62) | §9.1, §12, §13 |

- **Progetti**, ognuno col suo pre-volo prima di cominciare: 11.7 conversione fra File Format in una chiamata ([#473](https://github.com/zen-sol/cellstream/issues/473)), 11.8 file con password in lettura e scrittura ([#32](https://github.com/zen-sol/cellstream/issues/32)), 11.9 Rich Text ([#35](https://github.com/zen-sol/cellstream/issues/35)). Extra, solo se avanza tempo: 11.10 export verso altri formati ([#645](https://github.com/zen-sol/cellstream/issues/645)).
- **Velocità** (11.5): si misura prima e dopo sulla stessa macchina, a turni alternati, e si tiene solo un guadagno chiaro, con le soglie di §11 `PASS` e i valori uguali; senza guadagno l'issue si chiude coi numeri. Il deflate su un altro thread ([#563](https://github.com/zen-sol/cellstream/issues/563)) si adotta se la scrittura di xlsx M da PHP accelera almeno del 20% con la memoria nelle soglie, senza opzioni nell'API; se il thread non si può creare si scrive come oggi.
- **Fatti**: ogni fatto su Excel o LibreOffice ha la sua fixture e il suo test nella casella; se la fixture smentisce una decisione, la casella si ferma con una domanda.
- **Dopo la 1.0**, nella milestone [omonima](https://github.com/zen-sol/cellstream/milestone/6): grafici, immagini, pivot e macro ([#30](https://github.com/zen-sol/cellstream/issues/30)), motore di calcolo ([#31](https://github.com/zen-sol/cellstream/issues/31)), xlsb e fods ([#33](https://github.com/zen-sol/cellstream/issues/33)), Formule nella lingua dell'utente ([#38](https://github.com/zen-sol/cellstream/issues/38)), File Format scelto alla fine ([#459](https://github.com/zen-sol/cellstream/issues/459)), altri Binding ([#472](https://github.com/zen-sol/cellstream/issues/472)).
- **Chiuse senza farle**: un doppione ([#36](https://github.com/zen-sol/cellstream/issues/36), è [#472](https://github.com/zen-sol/cellstream/issues/472)); bloccate da altri ([#37](https://github.com/zen-sol/cellstream/issues/37), [#746](https://github.com/zen-sol/cellstream/issues/746), [#220](https://github.com/zen-sol/cellstream/issues/220), [#387](https://github.com/zen-sol/cellstream/issues/387)); contro una decisione già presa ([#755](https://github.com/zen-sol/cellstream/issues/755), [#756](https://github.com/zen-sol/cellstream/issues/756), [#577](https://github.com/zen-sol/cellstream/issues/577), [#73](https://github.com/zen-sol/cellstream/issues/73)); senza file reali ([#75](https://github.com/zen-sol/cellstream/issues/75), [#104](https://github.com/zen-sol/cellstream/issues/104), [#142](https://github.com/zen-sol/cellstream/issues/142), [#173](https://github.com/zen-sol/cellstream/issues/173), [#354](https://github.com/zen-sol/cellstream/issues/354), [#737](https://github.com/zen-sol/cellstream/issues/737), [#269](https://github.com/zen-sol/cellstream/issues/269)); il guadagno non vale il codice ([#34](https://github.com/zen-sol/cellstream/issues/34), [#43](https://github.com/zen-sol/cellstream/issues/43), [#44](https://github.com/zen-sol/cellstream/issues/44), [#45](https://github.com/zen-sol/cellstream/issues/45), [#56](https://github.com/zen-sol/cellstream/issues/56), [#68](https://github.com/zen-sol/cellstream/issues/68), [#148](https://github.com/zen-sol/cellstream/issues/148), [#522](https://github.com/zen-sol/cellstream/issues/522), [#782](https://github.com/zen-sol/cellstream/issues/782)). Nei pre-volo si sono chiuse anche [#105](https://github.com/zen-sol/cellstream/issues/105) (§9.2), [#322](https://github.com/zen-sol/cellstream/issues/322) (§9.4) e [#576](https://github.com/zen-sol/cellstream/issues/576) (§13). Un limite che resta, di quelli già in "Known limitations" dei README, passa fra quelli per scelta.
- **Rilasci**: una versione la decide l'utente; il ciclo automatico non preme "Rilascio".
- **Divisione**: caselle 11.0–11.11 nell'[issue di tracciamento](https://github.com/zen-sol/cellstream/issues/827).

### Fase 12: Editing

27. L'Editing di Workbook esistenti a memoria bassa ([#29](https://github.com/zen-sol/cellstream/issues/29)), come aggiornamenti 0.x prima della 1.0, finché l'API pubblica si può cambiare. Regole in §9.6, milestone [Fase 12](https://github.com/zen-sol/cellstream/milestone/9).

Il grilling (2026-12-28) ha stabilito:
- **Prima del motore di calcolo** ([#31](https://github.com/zen-sol/cellstream/issues/31)), che viene dopo, in una mappa sua: gli serve l'Editing per rimettere i risultati in un file esistente.
- **Quattro blocchi**, uno alla volta su tutti i formati, nell'ordine xlsx, ods, xls, csv: A (Value, Formula e Style di qualsiasi Cell, righe in fondo), B (Sheet, larghezze, celle unite, Document Properties), C (inserire e cancellare righe e colonne), D (spostare, nascondere, mostrare e duplicare uno Sheet; altezze delle righe, riquadri bloccati e orientamento di uno Sheet che c'è già). Il blocco D si è aggiunto nel pre-volo della 12.8 (**decisione dell'utente**, E1, 2026-12-29) e viene dopo C, prima della code review.
- **Pre-volo**: uno per il blocco A, dopo le fixture; B, C e D si dividono in caselle nel loro, quando il blocco prima è finito.
- **Nessuna riscrittura** del codice esistente come obiettivo a sé ([ADR 0006](../../adr/0006-editing-beside-reader-and-writer.md)).
- **Rilasci**: li decide l'utente; il primo sensato è una 0.4.0 con il blocco A di xlsx.
- **Fuori**: intestazioni e colonne calcolate delle tabelle ([#887](https://github.com/zen-sol/cellstream/issues/887)), leggere un Value dall'`Editor` ([#888](https://github.com/zen-sol/cellstream/issues/888)).
- **Divisione del blocco B** (**decisione dell'utente**, 12.8, E12): una casella per dato e per File Format, in tre gruppi: xlsx, ods, xls con csv.
- **Divisione del blocco C** (**decisione dell'utente**, 12.9, F11): righe e colonne insieme, perché la regola è la stessa; una PR per File Format, in quattro gruppi: xlsx, ods, xls, csv con le prove finali e la documentazione. Prima questa spec, poi in ogni formato Cell e righe, Formule e ciò che le contiene (col calcolo comune che sposta i riferimenti), unioni, matrici e pivot, tabelle, disegni, grafici e commenti, PHP e prove.
- **Divisione**: gruppi 12.0–12.12 nell'[issue di tracciamento](https://github.com/zen-sol/cellstream/issues/889).

Il Binding può partire prima (per esempio subito dopo la fase 4) se serve provare l'API con casi reali: l'ordine delle fasi 4–8 non è vincolante, quello delle fasi 1–3 sì.
