# Performance

Measured from PHP 8.3, through the Binding, on mixed data (integers, decimals, strings, Bools and dates) in 20 columns. Every measure has its own process, and a read touches every Value.

**Time**, in seconds: the median of 5 runs on 100,000 rows (65,536 in xls, the limit of the format).

| | cellstream | OpenSpout | PhpSpreadsheet | `fgetcsv`, `fputcsv` |
|---|---:|---:|---:|---:|
| xlsx read | **1.84** | 13.20 | 19.13 |  |
| xlsx write | **2.02** | 11.61 | 45.94 |  |
| ods read | **2.91** | 6.48 | 91.56 |  |
| ods write | **1.79** | 11.94 | 64.90 |  |
| xls read | **0.45** | not supported | 9.72 |  |
| xls write | **1.00** | not supported | 27.52 |  |
| csv read | **0.34** | 1.63 | 14.63 | 0.82 |
| csv write | **1.41** | 2.45 | 40.53 | 1.47 |

**Memory**, in MiB: the peak RSS of the process, net of an empty PHP script, on the same rows.

| | cellstream | OpenSpout | PhpSpreadsheet | `fgetcsv`, `fputcsv` |
|---|---:|---:|---:|---:|
| xlsx read | **6.8** | 3.9 | 4,500 |  |
| xlsx write | **6.4** | 2.1 | 1,280 |  |
| ods read | **2.7** | 1.6 | 2,751 |  |
| ods write | **3.2** | 1.5 | 1,597 |  |
| xls read | **6.5** | not supported | 832.1 |  |
| xls write | **5.5** | not supported | 800.1 |  |
| csv read | **1.9** | 0.7 | 1,066 | 0.4 |
| csv write | **2.6** | 0.7 | 1,078 | 0.4 |

**Memory on 1,048,576 rows**, in MiB. PhpSpreadsheet keeps every cell, and was stopped at 8 GiB.

| | cellstream | OpenSpout | PhpSpreadsheet | `fgetcsv`, `fputcsv` |
|---|---:|---:|---:|---:|
| xlsx read | **6.9** | 3.8 | over 8,192 |  |
| xlsx write | **6.2** | 1.8 | over 8,192 |  |
| ods read | **2.6** | 1.4 | not measured |  |
| ods write | **3.5** | 1.4 | over 8,192 |  |
| csv read | **1.7** | 0.8 | over 8,192 | 0.4 |
| csv write | **2.7** | 0.9 | over 8,192 | 0.6 |

OpenSpout and the csv functions of PHP stream too, and use less memory. In xlsx and xls, files with many distinct strings take up to 4 MiB more to keep or deduplicate them, and the rest goes to a temporary file: that is most of the difference between the two columns of cellstream.

xlsx and ods are compressed at level 5 of zlib; `WriteOptions::compression`, or `compression:` of `Writer::create` in PHP, takes any level from 1, the fastest, to 9, the smallest file.

Figures of 24 December 2026, on one machine (Ubuntu 24.04 in WSL2, PHP 8.3.37), with cellstream 0.2.0, OpenSpout 4.33.0 and PhpSpreadsheet 5.12.0; the memory of the other libraries is of 20 December, with the same versions. The [method](https://github.com/zen-sol/cellstream/blob/main/docs/spec/v1/11-obiettivi-misurabili.md) (in Italian), the [code](https://github.com/zen-sol/cellstream/tree/main/bench/) and the [raw results](https://github.com/zen-sol/cellstream/tree/main/bench/results/) are in the repository.

The chart of the README is drawn from the table of the times: `python -I scripts/readme_chart.py`.
