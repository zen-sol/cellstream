# Performance

Measured from PHP 8.3, through the Binding, on mixed data (integers, decimals, strings, Bools and dates) in 20 columns. Every measure has its own process, and a read touches every Value.

**Time**, in seconds: the median of 5 runs on 100,000 rows (65,536 for xls).

| | cellstream | Compared with | |
|---|---:|---|---:|
| xlsx read | **2.62** | OpenSpout 12.31 | 4.7× faster |
| xlsx write | **2.54** | OpenSpout 11.22 | 4.4× faster |
| ods read | **3.10** | OpenSpout 7.32 | 2.4× faster |
| ods write | **1.74** | OpenSpout 10.98 | 6.3× faster |
| xls read | **0.62** | PhpSpreadsheet 10.26 | 17× faster |
| xls write | **0.93** | PhpSpreadsheet 26.40 | 28× faster |
| csv read | **0.31** | `fgetcsv` 0.80 | 2.6× faster |
| csv write | **1.27** | `fputcsv` 1.44 | 1.1× faster |

**Memory**, in MiB: the peak RSS of the process, net of an empty PHP script, on 1,000 rows and on 1,048,576 rows (65,536 for xls, the limit of the format).

| | cellstream, 1,000 rows | cellstream, all rows | Compared with, all rows |
|---|---:|---:|---|
| xlsx read | 2.6 | **6.9** | OpenSpout 3.7 |
| xlsx write | 3.3 | **6.2** | OpenSpout 1.9 |
| ods read | 2.9 | **2.6** | OpenSpout 1.6 |
| ods write | 3.3 | **3.5** | OpenSpout 1.3 |
| xls read | 2.4 | **6.4** | PhpSpreadsheet 838 |
| xls write | 2.6 | **5.5** | PhpSpreadsheet 800 |
| csv read | 1.5 | **1.7** | `fgetcsv` 0.4 |
| csv write | 2.2 | **2.2** | `fputcsv` 0.4 |

OpenSpout and the csv functions of PHP stream too, and use less memory. In xlsx and xls, files with many distinct strings take up to 4 MiB more to keep or deduplicate them, and the rest goes to a temporary file: that is most of the difference between the two columns of cellstream.

xlsx and ods are compressed at level 5 of zlib; `WriteOptions::compression`, or `compression:` of `Writer::create` in PHP, takes any level from 1, the fastest, to 9, the smallest file.

Figures of 24 December 2026, on one machine (Ubuntu 24.04 in WSL2, PHP 8.3.37), with cellstream 0.2.0, OpenSpout 4.33.0 and PhpSpreadsheet 5.12.0; the memory of the other libraries is of 20 December, with the same versions. The ods rows, OpenSpout included, are of 25 December, with the code that follows 0.2.0: its files have a `<text:p/>` in every Cell, which makes them slower to read. The [method](https://github.com/zen-sol/cellstream/blob/main/docs/spec/v1/11-obiettivi-misurabili.md) (in Italian), the [code](https://github.com/zen-sol/cellstream/tree/main/bench/) and the [raw results](https://github.com/zen-sol/cellstream/tree/main/bench/results/) are in the repository.

The chart of the README is drawn from the table of the times: `python -I scripts/readme_chart.py`.
