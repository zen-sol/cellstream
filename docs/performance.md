# Performance

Measured from PHP 8.3, through the Binding, on mixed data (integers, decimals, strings, Bools and dates) in 20 columns. Every measure has its own process, and a read touches every Value.

**Time**, in seconds: the median of 5 runs on 100,000 rows (65,536 in xls, the limit of the format).

| | cellstream | OpenSpout | PhpSpreadsheet | `fgetcsv`, `fputcsv` |
|---|---:|---:|---:|---:|
| xlsx read | **1.75** | 12.50 | 20.04 |  |
| xlsx write | **1.85** | 11.28 | 48.34 |  |
| ods read | **2.53** | 7.78 | 97.62 |  |
| ods write | **1.67** | 11.90 | 69.60 |  |
| xls read | **0.44** | not supported | 9.40 |  |
| xls write | **0.98** | not supported | 26.67 |  |
| csv read | **0.33** | 1.54 | 14.16 | 0.81 |
| csv write | **1.30** | 2.35 | 39.47 | 1.39 |

**Memory**, in MiB: the peak RSS of the process, net of an empty PHP script, on the same rows.

| | cellstream | OpenSpout | PhpSpreadsheet | `fgetcsv`, `fputcsv` |
|---|---:|---:|---:|---:|
| xlsx read | **7.6** | 3.7 | 4,500 |  |
| xlsx write | **6.5** | 1.9 | 1,274 |  |
| ods read | **3.2** | 1.7 | 2,751 |  |
| ods write | **3.3** | 1.7 | 1,597 |  |
| xls read | **7.2** | not supported | 832.2 |  |
| xls write | **6.2** | not supported | 798.3 |  |
| csv read | **2.0** | 1.1 | 1,066 | 0.5 |
| csv write | **2.5** | 0.6 | 1,078 | 0.5 |

**Memory on 1,048,576 rows**, in MiB. PhpSpreadsheet keeps every cell, and was stopped at 8 GiB.

| | cellstream | OpenSpout | PhpSpreadsheet | `fgetcsv`, `fputcsv` |
|---|---:|---:|---:|---:|
| xlsx read | **7.4** | 4.0 | over 8,192 |  |
| xlsx write | **6.6** | 1.9 | over 8,192 |  |
| ods read | **3.3** | 1.7 | not measured |  |
| ods write | **3.7** | 1.6 | over 8,192 |  |
| csv read | **2.2** | 0.9 | over 8,192 | 0.5 |
| csv write | **2.7** | 0.6 | over 8,192 | 0.6 |

OpenSpout and the csv functions of PHP stream too, and use less memory. In xlsx and xls, a file whose strings are all different takes about 4 MiB more than one that repeats them, to keep or deduplicate them, and the rest goes to a temporary file.

xlsx and ods are compressed at level 5 of zlib; `WriteOptions::compression`, or `compression:` of `Writer::create` in PHP, takes any level from 1, the fastest, to 9, the smallest file.

Figures of 28 December 2026, on one machine (Ubuntu 24.04 in WSL2, PHP 8.3.37), with cellstream 0.3.0, OpenSpout 4.33.0 and PhpSpreadsheet 5.12.0; the memory of OpenSpout, PhpSpreadsheet and the csv functions was measured on 28 December 2026. The [method](https://github.com/zen-sol/cellstream/blob/main/docs/spec/v1/11-obiettivi-misurabili.md) (in Italian), the [code](https://github.com/zen-sol/cellstream/tree/main/bench/) and the [raw results](https://github.com/zen-sol/cellstream/tree/main/bench/results/) are in the repository.

The chart of the README is drawn from the table of the times: `python -I scripts/readme_chart.py`.
