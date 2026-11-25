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

**Dataset**: generatore deterministico versionato in `bench/` (PHP, xorshift con seed). S/M/L = 1K, 100K, 1.048.576 righe × 20 colonne con tipi misti (per xls L = 65.536); Sheet larghi; stringhe ripetute; Cell con Style; 30 righe + 1M righe vuote con Style; più Sheet; xls con uno Sheet pieno (65.536 × 256) e con 3 Sheet pieni.

**Dove**: memoria in CI; tempo a mano prima di ogni release su una macchina Linux x86_64 glibc (1 riscaldamento + 5 ripetizioni, mediana); risultati in JSONL committati. Spazio temporaneo registrato senza soglia.
