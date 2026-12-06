## 11. Obiettivi misurabili

([Obiettivi misurabili di memoria e performance della v1](https://github.com/zen-sol/cellstream/issues/10), baseline in [Profilo di memoria e tempo delle librerie PHP esistenti](https://github.com/zen-sol/cellstream/issues/7))

**Metrica**: picco di RSS del processo (`ru_maxrss` / `VmHWM`) al netto del baseline (script PHP vuoto con l'estensione caricata), un processo nuovo per misura. `memory_get_usage` è secondaria.

**Memoria (blocca il rilascio)**, per ogni File Format, in lettura e in scrittura:
- **(a) piattezza**: picco netto su L ≤ picco su S + **8 MB**. Vale anche per "30 righe + 1M righe vuote con Style" e per i casi limite di xls;
- **(b) tetto**: picco netto ≤ budget + **32 MB** (96 MB con il default);
- Sheet larghi (16.384 colonne): vale solo (a), fra 1K e 100K righe; (b) si registra.

**Tempo (blocca solo come soglia minima)**:
- xlsx e ods: mediana ≤ OpenSpout sul dataset M (2M di Cell), nella sua configurazione più veloce documentata, a versione bloccata. Obiettivo orientativo: verso libxl;
- csv: ≤ `fgetcsv`/`fputcsv` a parità di lavoro;
- xls: più veloce di PhpSpreadsheet.

**Cosa si cronometra**: tutto da PHP. Lettura: tutte le righe, toccando ogni Value. Scrittura: righe generate nel ciclo dallo stesso codice deterministico per ogni libreria, file su disco locale, riaperto per verifica.

**Dataset**: generatore deterministico versionato in `bench/` (PHP, xorshift con seed). S/M/L = 1K, 100K, 1.048.576 righe × 20 colonne con tipi misti (per xls L = 65.536); Sheet larghi; stringhe ripetute; Cell con Style; 30 righe + 1M righe vuote con Style; più Sheet; xls con uno Sheet pieno (65.536 × 256) e con 3 Sheet pieni. Il generatore ([#523](https://github.com/zen-sol/cellstream/issues/523) 8.6) è xorshift128+ con shift 23, 18, 5 (il risultato è la somma dei due stati prima del passo) e stato iniziale `[seed, seed ^ 0x9E3779B97F4A7C15]`; ogni estrazione usa i 53 bit alti, `u`. La colonna i ha il tipo i mod 5: intero `u mod 2.000.001 − 1.000.000`, decimale `(u mod 10⁸) / 100`, stringa, booleano `u mod 2 = 1`, data 2000-01-01 + `u mod 36.525` giorni. Una stringa ha lunghezza 8 + `u mod 17` e caratteri `[a-zA-Z0-9]`, 8 per estrazione in base 62 dalla cifra meno significativa; con le stringhe ripetute la colonna pesca `u mod 1000` da 1000 stringhe generate all'inizio. Con gli Style, dopo ogni Value si estrae l'indice `u mod 8`, i cui bit sono grassetto, riempimento `FFFF00` e formato numerico `0.00`. Il test di determinismo fissa lo SHA-256 delle righe di S col seed 1: il port in Rust deve dare gli stessi.

**Dove**: memoria in CI dalla fase pubblica, nella Fase 8 in WSL2 come il tempo ([Grilling della Fase 8](https://github.com/zen-sol/cellstream/issues/519), Q2, [#521](https://github.com/zen-sol/cellstream/issues/521)); tempo a mano prima di ogni release su una macchina Linux x86_64 glibc (1 riscaldamento + 5 ripetizioni, mediana); risultati in JSONL committati, un file per sessione in `bench/results/<data>-<commit>.jsonl` (libreria e versione, formato, dataset, operazione, RSS netto, mediana e ripetizioni, spazio temporaneo, macchina), e uno script che li stampa contro queste soglie. Spazio temporaneo registrato senza soglia. Dal lato Rust, `criterion` in `crates/cellstream/benches/` con il generatore portato in Rust (stessi seed) misura il Core da solo sul dataset M: il costo del Binding è la differenza col tempo da PHP ([Grilling della Fase 8](https://github.com/zen-sol/cellstream/issues/519), Q4, Q10).
