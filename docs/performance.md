# Performance

Measured from PHP 8.3, through the Binding, on mixed data (integers, decimals, strings, Bools and dates) in 20 columns. Every measure has its own process, and a read touches every Value.

**Edit** and **append** change an existing xlsx, ods or xls with `CellStream\Editor`: edit changes one text cell of a file of the rows of the table and saves it; append adds those rows at the end of a file of 1,000 rows and saves it (1,047,576 rows in the last table, and 64,536 in xls, up to the limit of the format). PhpSpreadsheet loads the file, changes it and saves it; OpenSpout does not edit files. The `Editor` is newer than 0.3.0, and the lines of edit and append were measured on 29 December 2026. PhpSpreadsheet refuses to load the ods of the largest table, whose XML is over its own limit: the table says "refused".

**Time**, in seconds: the median of 5 runs on 100,000 rows (65,536 in xls, the limit of the format).

| | cellstream | OpenSpout | PhpSpreadsheet | `fgetcsv`, `fputcsv` |
|---|---:|---:|---:|---:|
| xlsx read | **1.75** | 12.50 | 20.04 |  |
| xlsx write | **1.85** | 11.28 | 48.34 |  |
| xlsx edit | **1.96** | not supported | 34.40 |  |
| xlsx append | **2.15** | not supported | 45.73 |  |
| ods read | **2.53** | 7.78 | 97.62 |  |
| ods write | **1.67** | 11.90 | 69.60 |  |
| ods edit | **2.42** | not supported | 125.50 |  |
| ods append | **3.12** | not supported | 67.85 |  |
| xls read | **0.44** | not supported | 9.40 |  |
| xls write | **0.98** | not supported | 26.67 |  |
| xls edit | **2.05** | not supported | 14.31 |  |
| xls append | **1.69** | not supported | 25.22 |  |
| csv read | **0.33** | 1.54 | 14.16 | 0.81 |
| csv write | **1.30** | 2.35 | 39.47 | 1.39 |

**Memory**, in MiB: the peak RSS of the process, net of an empty PHP script, on the same rows.

| | cellstream | OpenSpout | PhpSpreadsheet | `fgetcsv`, `fputcsv` |
|---|---:|---:|---:|---:|
| xlsx read | **7.6** | 3.7 | 4,500 |  |
| xlsx write | **6.5** | 1.9 | 1,274 |  |
| xlsx edit | **4.8** | not supported | 4,707 |  |
| xlsx append | **6.0** | not supported | 1,286 |  |
| ods read | **3.2** | 1.7 | 2,751 |  |
| ods write | **3.3** | 1.7 | 1,597 |  |
| ods edit | **4.5** | not supported | 3,298 |  |
| ods append | **5.0** | not supported | 1,626 |  |
| xls read | **7.2** | not supported | 832.2 |  |
| xls write | **6.2** | not supported | 798.3 |  |
| xls edit | **4.0** | not supported | 924.0 |  |
| xls append | **9.2** | not supported | 799.6 |  |
| csv read | **2.0** | 1.1 | 1,066 | 0.5 |
| csv write | **2.5** | 0.6 | 1,078 | 0.5 |

**Private memory per process, 20 processes**, in MiB, on the same rows: 20 PHP processes forked from one, with opcache enabled and already warm, each adding the peak of its private pages (`Private_Clean` and `Private_Dirty`), net of 20 processes that only load the harness. It leaves out what the processes share, such as the code of the extension, and is what one more worker costs the machine. PhpSpreadsheet was not measured: 20 of its processes do not fit in RAM.

| | cellstream | OpenSpout | `fgetcsv`, `fputcsv` |
|---|---:|---:|---:|
| xlsx read | **1.6** | 2.8 |  |
| xlsx write | **2.3** | 0.8 |  |
| ods read | **0.4** | 0.5 |  |
| ods write | **1.0** | 0.8 |  |
| xls read | **1.4** | not supported |  |
| xls write | **1.8** | not supported |  |
| csv read | **0.2** | 0.2 | 0.1 |
| csv write | **0.3** | 0.2 | 0.2 |

The cellstream of this table is newer than 0.3.0: it keeps at most 1 MiB of strings in memory when reading and 2 MiB when writing, against the 4 MiB of 0.3.0.

**Memory on 1,048,576 rows**, in MiB. PhpSpreadsheet keeps every cell, and was stopped at 8 GiB.

| | cellstream | OpenSpout | PhpSpreadsheet | `fgetcsv`, `fputcsv` |
|---|---:|---:|---:|---:|
| xlsx read | **7.4** | 4.0 | over 8,192 |  |
| xlsx write | **6.6** | 1.9 | over 8,192 |  |
| xlsx edit | **6.0** | not supported | over 8,192 |  |
| xlsx append | **6.1** | not supported | over 8,192 |  |
| ods read | **3.3** | 1.7 | not measured |  |
| ods write | **3.7** | 1.6 | over 8,192 |  |
| ods edit | **4.3** | not supported | refused |  |
| ods append | **4.8** | not supported | over 8,192 |  |
| csv read | **2.2** | 0.9 | over 8,192 | 0.5 |
| csv write | **2.7** | 0.6 | over 8,192 | 0.6 |

OpenSpout and the csv functions of PHP stream too, and their peak RSS is lower. In xlsx and xls, with 0.3.0, a file whose strings are all different takes about 4 MiB more than one that repeats them, to keep or deduplicate them, and the rest goes to a temporary file.

xlsx and ods are compressed at level 5 of zlib; `WriteOptions::compression`, or `compression:` of `Writer::create` in PHP, takes any level from 1, the fastest, to 9, the smallest file.

Figures of 28 December 2026, on one machine (Ubuntu 24.04 in WSL2, PHP 8.3.37), with cellstream 0.3.0, OpenSpout 4.33.0 and PhpSpreadsheet 5.12.0; the memory of OpenSpout, PhpSpreadsheet and the csv functions was measured on 28 December 2026. The [method](https://github.com/zen-sol/cellstream/blob/main/docs/spec/v1/11-obiettivi-misurabili.md) (in Italian), the [code](https://github.com/zen-sol/cellstream/tree/main/bench/) and the [raw results](https://github.com/zen-sol/cellstream/tree/main/bench/results/) are in the repository.

The chart of the README is drawn from the table of the times: `python -I scripts/readme_chart.py`.
