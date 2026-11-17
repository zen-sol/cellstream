# Profilo di memoria e tempo delle librerie PHP esistenti

Ricerca per la issue #7 (figlia della mappa #1, blocca #10). Data di raccolta: 2026-11-17.

**Domanda.** Qual è il profilo di memoria e tempo noto di PhpSpreadsheet, OpenSpout e libxl (e di PHPExcel come riferimento storico) nella Streaming Read e nella Streaming Write di Workbook grandi, per ciascun File Format? Quale metodologia di benchmark ripetibile adottiamo?

**Vincolo (ADR 0001).** Le fonti sono solo benchmark pubblicati, documentazione, issue, changelog e advisory. Non abbiamo letto il codice sorgente di nessuna libreria di fogli di calcolo, e neppure il codice delle suite di benchmark che stanno dentro i loro repository.

## In breve

- **PhpSpreadsheet** carica l'intero Workbook in memoria come grafo di oggetti Cell. La documentazione dichiara circa 1 KB per Cell (1,6 KB su PHP a 64 bit). Nel benchmark esterno più recente, la lettura di 2 milioni di Cell xlsx richiede **40,8 s e circa 4,5 GB** di memoria di processo.
- **OpenSpout** fa Streaming Read e Streaming Write, e la sua memoria resta costante al crescere del file: "meno di 3 MB" secondo il README, 130 MB piatti di memoria di processo nel benchmark esterno. È però da 3 a 5 volte più lento di soluzioni native o di writer PHP ottimizzati.
- **libxl** (tramite l'estensione php_excel) è circa 10 volte più veloce di PhpSpreadsheet. Non fa streaming: tiene il Workbook nell'heap C, fuori dalla contabilità di PHP, e la sua memoria cresce in modo lineare (908 MB per scrivere 2 milioni di Cell).
- **PHPExcel** è archiviata dal 2019. I numeri del 2014 servono solo come riferimento storico: con 1.048.576 righe e 10 colonne supera persino un `memory_limit` di 8 GB.
- **Mancano del tutto** benchmark pubblici per xls, ods e csv, per qualunque libreria. Non esiste nemmeno un benchmark del vendor di libxl.
- **Trappola di misura**: `memory_get_peak_usage()` e `memory_limit` non vedono la memoria allocata da libxml/SimpleXML né quella delle librerie C. Per PhpSpreadsheet la differenza è di circa 3,6 volte. Bisogna misurare il picco di RSS del processo.

## 1. Numeri noti

### 1.1 Benchmark php_excel 2.0 / PhpSpreadsheet / OpenSpout (aprile 2026)

Fonte: Ilia Alshanetsky, ["PHP Excel 2.0: the C extension for Excel that PHP should have had all along"](https://ilia.ws/blog/php-excel-2-0-the-c-extension-for-excel-that-php-should-have-had-all-along) (anche su [dev.to](https://dev.to/iliaa/phpexcel-20-the-c-extension-for-excel-that-php-should-have-had-all-along-5gfi)). Il post è legato al rilascio di php_excel 2.0 del 5 aprile 2026.

- **Ambiente**: PHP 8.4.19 NTS, PhpSpreadsheet 5.5.0. La versione di OpenSpout, quella di LibXL e l'hardware non sono dichiarati.
- **Dataset**: xlsx con 20 colonne di interi, float e stringhe, da 1.000 a 100.000 righe. Il tempo è misurato con `hrtime()`.
- **Memoria**: è il valore `VmPeak` di `/proc/self/status`. Il testo lo chiama anche "RSS", ma VmPeak è il picco di memoria **virtuale**, non di RSS (vedi la sezione 3).
- **Conflitto di interessi**: l'autore è anche l'autore di php_excel.

Scrittura xlsx:

| Righe | Cell | php_excel (libxl) | PhpSpreadsheet 5.5.0 |
|---|---|---|---|
| 1.000 | 20K | 0,05 s / 85 MB | 0,45 s / 162 MB |
| 10.000 | 200K | 0,55 s / 153 MB | 4,59 s / 282 MB |
| 50.000 | 1M | 2,72 s / 508 MB | 24,7 s / 790 MB |
| 100.000 | 2M | 5,37 s / 908 MB | 51,1 s / 1.415 MB |

Lettura xlsx:

| Righe | Cell | php_excel (libxl) | PhpSpreadsheet 5.5.0 | OpenSpout |
|---|---|---|---|---|
| 1.000 | 20K | 0,05 s / 83 MB | 0,39 s / 175 MB | 0,16 s / 126 MB |
| 10.000 | 200K | 0,47 s / 144 MB | 3,74 s / 578 MB | 1,48 s / 130 MB |
| 50.000 | 1M | 2,60 s / 422 MB | 20,1 s / 2.317 MB | 8,00 s / 130 MB |
| 100.000 | 2M | 5,19 s / 767 MB | 40,8 s / 4.501 MB | 16,6 s / 130 MB |

Lo stesso post riporta che `memory_get_peak_usage()` dà **2 MB costanti** per php_excel e **1.254 MB** per PhpSpreadsheet a 100K righe, contro i 4.501 MB della memoria di processo. Stima inoltre il grafo di oggetti di PhpSpreadsheet in circa 0,5 KB per Cell.

### 1.2 Confronto tra pacchetti a 100K righe (maggio 2026)

Fonte: README di [kolay/xlsx-stream su Packagist](https://packagist.org/packages/kolay/xlsx-stream). È una libreria concorrente, quindi parte in causa. Dichiara solo "latest stables, May 2026". Non dichiara il numero di colonne, la versione di PHP né l'hardware, e la tabella non ha una colonna di memoria. Lo stesso README avverte che i numeri "predate the v3.1/v3.2 speedups" del suo pacchetto.

| Libreria | Scrittura | Lettura |
|---|---|---|
| kolay/xlsx-stream | 0,65 s | 1,75 s |
| avadim/fast-excel-writer / -reader | 5,23 s | 4,60 s |
| openspout | 5,77 s | 9,90 s |
| fast-excel | 7,30 s | 8,50 s |
| phpspreadsheet | 30,62 s | 29,95 s |

Il rapporto PhpSpreadsheet/OpenSpout (circa 5 volte in scrittura e 3 in lettura) è coerente con la sezione 1.1.

### 1.3 PhpSpreadsheet: documentazione ufficiale

- **Memoria per Cell**: "PhpSpreadsheet holds all cell objects in memory", con una media di "about 1k per cell (1.6k on 64-bit PHP)" ([Memory saving](https://phpspreadsheet.readthedocs.io/en/latest/topics/memory_saving/)). La pagina non indica né la data né la versione della misura: la cifra è ereditata da PHPExcel.
- **"Looping the Loop"** ([doc](https://phpspreadsheet.readthedocs.io/en/latest/topics/Looping%20the%20Loop/)):
  - Dataset: il "Financial Sample" di Microsoft portato a 7.001 righe × 16 colonne (meno di 120K Cell).
  - Dopo il caricamento il processo usa 47.104 KB, cioè circa 0,4 KB per Cell incluso il baseline di PHP.
  - `toArray()` aggiunge +10 MB in 0,67 s; `rangeToArray()` a blocchi aggiunge +2 MB in 0,68 s; gli iteratori non aggiungono memoria e impiegano 0,093 s.
  - Né la versione di PHP né quella della libreria sono dichiarate.
- **Read filter e lettura a blocchi** ([Reading files](https://phpspreadsheet.readthedocs.io/en/latest/topics/reading-files/)): le Cell escluse dal filtro non vengono caricate, quindi il filtro riduce la memoria. La documentazione non dichiara alcun beneficio sul tempo, e il file viene comunque attraversato.
- **`setReadEmptyCells(false)`** è consigliato per i fogli con molte Cell vuote dotate di Style (solo per xlsx e xls).
- **`listWorksheetInfo()`** restituisce le dimensioni del Sheet "without needing to load and parse the whole file".

### 1.4 PhpSpreadsheet: issue

- **[PhpSpreadsheet #1777](https://github.com/PHPOffice/PhpSpreadsheet/issues/1777)** (aperta il 5 gennaio 2021, PHP 7.4, ultima PhpSpreadsheet disponibile a gennaio 2021):
  - Il caso iniziale è un xlsx da 70 MB con circa 2 milioni di righe che supera `memory_limit` = 512 MB.
  - Un altro utente riporta che un file da 2 MB raggiunge un picco di **434 MB**. Ridotto a circa 30 righe (82 KB), il picco sale a **652 MB**. Con `setReadDataOnly(true)` e `setReadEmptyCells(false)` si scende rispettivamente a 22 MB e 2 MB.
  - La causa sospettata sono le righe vuote con uno Style applicato (per esempio uno sfondo), che vengono materializzate.
  - La issue è stata chiusa il 20 aprile 2022 senza una correzione esplicita.
- **[Laravel-Excel #2793](https://github.com/SpartnerNL/Laravel-Excel/issues/2793)** (10 agosto 2020, PHP 7.4.9, Laravel-Excel 3.1.21):
  - Un xlsx da più di 10 MB (75 MB decompresso) uccide il processo.
  - Il tracciamento indica `simplexml_load_string` dentro PhpSpreadsheet, che alloca circa 2 GB per il foglio intero.
  - Leggere a blocchi non aiuta, perché il picco avviene prima dell'iterazione.
  - Il reporter osserva che `memory_limit` non conta le allocazioni di SimpleXML, mentre il limite del container sì (osservazione non verificata dal maintainer). Il fenomeno riguarda solo xlsx.

### 1.5 PhpSpreadsheet: advisory ods

[CVE-2026-108359](https://www.mend.io/vulnerability-database/CVE-2026-108359/) riguarda le versioni precedenti a 1.30.7, 2.1.19, 2.4.8, 3.10.8 e 5.10.0. Il reader ods accetta un attributo `table:number-rows-repeated` senza limiti e materializza una Cell per ogni riga ripetuta. Un ods minuscolo può così esaurire CPU e memoria. È l'unico dato pubblico trovato sul consumo di PhpSpreadsheet con ods.

### 1.6 OpenSpout e Box Spout

- **[README di OpenSpout](https://github.com/openspout/openspout)**: elabora file molto grandi "keeping the memory usage really low (less than 3MB)". Il README non riporta numeri, dataset né metodologia. L'ultima versione è la v5.14.1 del 17 novembre 2026 ([Packagist](https://repo.packagist.org/p2/openspout/openspout.json)).
- **[Documentazione di OpenSpout](https://github.com/openspout/openspout/blob/4.x/docs/documentation.md)**:
  - "In order to keep the memory usage really low, OpenSpout does not de-duplicate strings when using shared strings."
  - "Processing XLSX and ODS files requires temporary files to be created."
  - Le inline string sono "less optimized … but faster to process".
  - Il supporto agli Style è parziale.
- **[Box Spout](https://github.com/box/spout)**, progenitore di OpenSpout, è archiviato dal 26 maggio 2022. Dichiarava lo stesso "less than 3MB" e test di performance su file da 1 milione di righe, senza pubblicarne i risultati.
- La cifra "< 3 MB" va letta come heap PHP (`memory_get_usage`). In memoria di processo il benchmark della sezione 1.1 misura circa 130 MB piatti, e il valore è VmPeak: include il baseline dell'interprete e lo spazio virtuale.

### 1.7 libxl / php_excel

- Il vendor non pubblica benchmark. Gli unici numeri sono quelli della sezione 1.1 (2026) e quelli del 2014 della sezione 1.8.
- libxl tiene il Workbook nell'heap C. Per questo `memory_get_peak_usage` resta a 2 MB mentre il processo cresce in modo lineare, fino a 767 MB in lettura e 908 MB in scrittura per 2 milioni di Cell.
- libxl non fa Streaming Read né Streaming Write. È veloce ma non a memoria costante.
- Una [comparativa del 2017](https://www.cnblogs.com/techtalk/articles/10597951.html) segnala che la versione di prova legge al massimo 300 Cell. Di questo limite bisogna tenere conto se si fanno benchmark con licenza trial.

### 1.8 PHPExcel (storico)

[Archiviata](https://github.com/PHPOffice/PHPExcel) il 2 gennaio 2019. L'ultima versione è la 1.8.1 del 2015, deprecata nel 2017 in favore di PhpSpreadsheet.

Fonte: Martin Brotzeller, ["Performant Handling of Excel Files in PHP"](https://blog.mayflower.de/4922-Performant-Handling-Excel-Files-PHP.html), Mayflower, 18 settembre 2014.

- Le versioni non sono dichiarate.
- Memoria di PHPExcel come `memory_get_peak_usage(true)` / totale stimato con `ps`. Per libxl c'è solo `ps`.

| Caso (scrittura) | libxl | PHPExcel |
|---|---|---|
| 1 Sheet, 10 col × 1.000 righe | 58 ms / 28 MB | 599 ms / 14 MB (40 MB) |
| 1 Sheet, 10 col × 500.000 righe | 34 s / 985 MB | **37 min** / 4,2 GB |
| 1 Sheet, 10 col × 1.048.576 righe | 74 s / 2,1 GB | errore: supera `memory_limit` = 8 GB |
| 1 Sheet, 16.384 col × 10 righe | 1,01 s / 54 MB | 10 s / 148 MB (170 MB) |
| 10.000 Sheet da 1 Cell | 124 s / 62 MB | 124 s / 93 MB (123 MB) |

In lettura (200.000 letture da un xlsx con 40.000 valori) PHPExcel impiega 55 s e libxl 0,7 s.

Altri dati storici: la documentazione di PHPExcel riportava già "about 1k/cell" e proponeva il cell caching (gzip in memoria, file temporanei, APC, memcache, SQLite). Una misura utente su Stack Overflow (fonte secondaria, non verificata) indica, per 10K righe, 370 MB senza cache contro 181 MB con `cache_in_memory_gzip`, a fronte di circa 70 s contro 110 s.

### 1.9 Copertura per File Format

| | csv | xls | xlsx | ods |
|---|---|---|---|---|
| PhpSpreadsheet | nessun numero pubblico | nessun numero pubblico | 1.1, 1.2, 1.3, 1.4 | solo la CVE in 1.5 |
| OpenSpout | nessun numero pubblico | non supportato | 1.1, 1.2 (solo lettura in 1.1) | nessun numero pubblico |
| libxl | non supportato | Mayflower 2014 (in aggregato con xlsx) | 1.1, 1.8 | non supportato |
| PHPExcel | nessuno | Mayflower 2014 | Mayflower 2014 | nessuno |

Per xls e ods, e in parte per csv, la baseline dovremo produrla noi (sezione 4).

## 2. Cause dichiarate del consumo di memoria

1. **Modello a Workbook intero (PhpSpreadsheet, PHPExcel, libxl).** Ogni Cell diventa un oggetto, o una struttura C, che resta in memoria fino al salvataggio o alla fine della lettura. Il costo dichiarato è da 0,5 a 1,6 KB per Cell. Non dipende dal File Format ([Memory saving](https://phpspreadsheet.readthedocs.io/en/latest/topics/memory_saving/); [Ilia 2026](https://ilia.ws/blog/php-excel-2-0-the-c-extension-for-excel-that-php-should-have-had-all-along)).
2. **DOM XML completo con SimpleXML (PhpSpreadsheet, xlsx).** Il foglio viene caricato come albero DOM prima di qualunque iterazione. Questa memoria sta fuori dal gestore di PHP: non la vede `memory_limit` e non la vede `memory_get_usage`. Per questo la lettura a blocchi non abbassa il picco ([Laravel-Excel #2793](https://github.com/SpartnerNL/Laravel-Excel/issues/2793); [Ilia 2026](https://ilia.ws/blog/php-excel-2-0-the-c-extension-for-excel-that-php-should-have-had-all-along)).
3. **Materializzazione di Cell vuote con Style.** Un file da 82 KB può costare 652 MB ([#1777](https://github.com/PHPOffice/PhpSpreadsheet/issues/1777)). Il caso estremo, in ods, sono le ripetizioni `number-rows-repeated` espanse ([CVE-2026-108359](https://www.mend.io/vulnerability-database/CVE-2026-108359/)).
4. **Number Format e Style letti per ogni Cell.** `setReadDataOnly(true)` li salta e riduce molto la memoria, al prezzo di non distinguere più date e numeri ([Reading files](https://phpspreadsheet.readthedocs.io/en/latest/topics/reading-files/); [#1777](https://github.com/PHPOffice/PhpSpreadsheet/issues/1777)).
5. **Copie in array** (`toArray()`) sopra il grafo di oggetti: +10 MB per 120K Cell ([Looping the Loop](https://phpspreadsheet.readthedocs.io/en/latest/topics/Looping%20the%20Loop/)).
6. **Il cell caching sposta la memoria ma non la elimina.** Trasferisce le Cell su un backend PSR-16 (disco, APCu, Redis), "at a cost of speed" ([Memory saving](https://phpspreadsheet.readthedocs.io/en/latest/topics/memory_saving/)).
7. **OpenSpout: memoria costante, pagata con file temporanei.** Le shared string non vengono deduplicate (file più grandi) e per xlsx e ods servono file temporanei ([documentazione di OpenSpout](https://github.com/openspout/openspout/blob/4.x/docs/documentation.md)). La I/O su disco e lo spazio temporaneo vanno quindi misurati.

## 3. Problemi metodologici delle fonti esistenti

- **Nessuna fonte misura il picco di RSS in modo corretto.** Ilia usa VmPeak, che è memoria virtuale. Mayflower usa `ps` campionato. Le altre fonti usano `memory_get_peak_usage`, che ignora libxml e l'heap C. Il "< 3 MB" di OpenSpout e i "130 MB" dello stesso OpenSpout sono quindi grandezze diverse, non numeri in conflitto.
- Le versioni sono spesso assenti ("latest stables") e l'hardware non viene mai dichiarato.
- I dataset sono solo sintetici a 20 colonne. Mancano Sheet larghi, stringhe ripetute, Cell con Style e Workbook con più Sheet.
- Due delle tre fonti recenti vengono dagli autori di librerie concorrenti.
- Non ci sono ripetizioni né varianza dichiarate.

## 4. Metodologia di benchmark consigliata

Obiettivo: numeri confrontabili tra cellstream e le librerie esistenti, rieseguibili in CI e su una macchina di riferimento.

### 4.1 Dataset

Vanno generati in modo deterministico da un seed fisso, nei quattro File Format, scritti da uno strumento terzo usato come oracolo a scatola chiusa (ADR 0001) oppure dal nostro writer, una volta validato.

| ID | Forma | Scopo |
|---|---|---|
| S | 1.000 righe × 20 col | overhead fisso e avvio |
| M | 100.000 righe × 20 col (2M Cell) | confronto diretto con le sezioni 1.1 e 1.2 |
| L | 1.048.576 righe × 20 col (~21M Cell) | limite di riga di xlsx; prova della memoria costante |
| W | 1.000 righe × 16.384 col | Sheet larghi (righe enormi in memoria) |
| SS | M con il 90% di stringhe ripetute da un vocabolario di 1.000 voci | shared string table grande / dedup |
| ST | M con Style e Number Format (date, percentuali) su ogni Cell | costo degli Style |
| E | 30 righe di dati + 1M righe vuote con Style; per ods con `number-rows-repeated` | caso #1777 e CVE |
| MS | 50 Sheet × 20.000 righe | Workbook con più Sheet |

Tipi di colonna: intero, float, stringa corta, stringa unica lunga, data, booleano, Cell vuota sparsa. Per xls il limite è di 65.536 righe per Sheet: L va ridotto a 65.536 righe oppure distribuito su più Sheet.

### 4.2 Carichi

- **Streaming Read**: aprire il file, iterare tutte le Cell di tutti gli Sheet e accumulare un checksum (per esempio la somma dei numeri e un hash delle stringhe). Così nessuna libreria può saltare il lavoro in modo pigro, e l'output si verifica contro il valore atteso.
- **Streaming Write**: le righe arrivano da un generatore PHP, in modo che i dati sorgente non pesino in memoria. Alla fine si chiude il file e se ne valida la rilettura con un oracolo.
- **Configurazione delle librerie**: per ognuna, sia quella di default sia quella "ottimizzata" documentata. Per PhpSpreadsheet: `setReadDataOnly(true)`, `setReadEmptyCells(false)`, iteratori al posto di `toArray()`. Per OpenSpout: inline string e shared string.

### 4.3 Misure

- **Picco di RSS del processo** come metrica primaria: `ru_maxrss` di `getrusage`, letto dal processo padre con `/usr/bin/time -v` ("Maximum resident set size") oppure `getrusage(RUSAGE_CHILDREN)`. In alternativa, `VmHWM` (non VmPeak) da `/proc/<pid>/status` alla fine del processo.
- **Baseline**: va sottratto, e riportato a parte, l'RSS di uno script PHP vuoto con le stesse estensioni caricate.
- **Metriche secondarie**: `memory_get_peak_usage(true)` per separare l'heap PHP da quello nativo, tempo wall (`hrtime`), CPU user+sys, spazio su disco temporaneo (picco della directory temporanea) e dimensione del file scritto.
- **Verifica della costanza di memoria**: RSS su S, M e L. La pendenza RSS/Cell deve essere circa 0, ed è il criterio per dire che una libreria fa davvero Streaming Read o Streaming Write.

### 4.4 Ambiente e ripetibilità

- **Un processo nuovo per ogni misura.** `ru_maxrss` è monotono e la memoria liberata non torna indietro.
- **Ripetizioni**: almeno 1 di riscaldamento (cache del file system) e 5 misurate. Si riportano mediana, minimo e massimo.
- **Configurazione PHP**: `memory_limit=-1`. Il vero limite è un cgroup o un container (per esempio `docker run --memory=8g`), così un OOM risulta come esito e non come crash ambiguo. OPcache CLI abilitato, JIT spento (oppure entrambe le configurazioni, dichiarate). PHP NTS di una versione fissata (8.4.x o 8.5.x).
- **Versioni**: bloccate con `composer.lock`, che va pubblicato insieme ai risultati. Si dichiara anche la versione di libxl, se si usa la licenza piena (la trial legge solo 300 Cell).
- **Ambiente**: Linux x86_64 con CPU, RAM, disco e kernel dichiarati, file su disco locale (non su tmpfs) e governor della CPU fisso.
- **Strumenti**: `hyperfine` per i tempi con ripetizioni ed export JSON, `/usr/bin/time -v` per RSS, oppure un piccolo harness che fa fork del processo e raccoglie `getrusage`. PHPBench va bene per i micro-benchmark, ma lavora nello stesso processo e quindi non è adatto al picco di RSS.
- **Formato dei risultati**: un file JSONL per ogni combinazione (libreria, versione, File Format, dataset, carico, configurazione), con tutte le metriche, committato nel repository.

### 4.5 Spunti per gli obiettivi della v1 (da decidere in #10)

La decisione spetta a #10. Questi sono soltanto ordini di grandezza ancorati ai dati raccolti sopra:

- **Memoria**: picco di RSS netto sopra il baseline indipendente dalle dimensioni (S ≈ M ≈ L entro pochi MB) in Streaming Read e Streaming Write, per tutti i File Format. È il comportamento di OpenSpout, ma misurato come RSS reale.
- **Tempo**: su xlsx M (2M Cell) almeno al pari di OpenSpout (circa 6 s in scrittura e circa 10-17 s in lettura sulle macchine delle fonti), con come obiettivo a lungo termine l'ordine di grandezza di libxl (circa 5 s). Bisogna però rimisurare tutti sulla stessa macchina prima di fissare i numeri.
- **Robustezza**: il caso E (Cell vuote con Style e `number-rows-repeated`) non deve far crescere la memoria.

## Fonti

- PhpSpreadsheet: [Memory saving](https://phpspreadsheet.readthedocs.io/en/latest/topics/memory_saving/), [Reading files](https://phpspreadsheet.readthedocs.io/en/latest/topics/reading-files/), [Looping the Loop](https://phpspreadsheet.readthedocs.io/en/latest/topics/Looping%20the%20Loop/), [issue #1777](https://github.com/PHPOffice/PhpSpreadsheet/issues/1777), [versioni su Packagist](https://repo.packagist.org/p2/phpoffice/phpspreadsheet.json) (ultima 5.11.0, 8 novembre 2026), [CVE-2026-108359](https://www.mend.io/vulnerability-database/CVE-2026-108359/)
- Laravel-Excel: [issue #2793](https://github.com/SpartnerNL/Laravel-Excel/issues/2793)
- OpenSpout: [README](https://github.com/openspout/openspout), [documentation.md](https://github.com/openspout/openspout/blob/4.x/docs/documentation.md), [Packagist](https://repo.packagist.org/p2/openspout/openspout.json); Box Spout: [README](https://github.com/box/spout)
- libxl/php_excel: [Ilia Alshanetsky, 2026](https://ilia.ws/blog/php-excel-2-0-the-c-extension-for-excel-that-php-should-have-had-all-along), [php_excel](https://github.com/iliaal/php_excel/)
- PHPExcel: [repository archiviato](https://github.com/PHPOffice/PHPExcel), [Mayflower 2014](https://blog.mayflower.de/4922-Performant-Handling-Excel-Files-PHP.html)
- Confronti di terze parti: [kolay/xlsx-stream](https://packagist.org/packages/kolay/xlsx-stream), [avadim/fast-excel-benchmark](https://github.com/aVadim483/fast-excel-benchmark) (suite senza risultati pubblicati nel README)
