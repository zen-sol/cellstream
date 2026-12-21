# Avvisi del corpus

I file del corpus (spec §12) non sono nel repo: `cargo xtask corpus fetch` li scarica in `corpus/files/` dal commit fissato in [manifest.toml](manifest.toml). Gli snapshot di [`crates/cellstream/tests/snapshots/corpus/`](../crates/cellstream/tests/snapshots/corpus/README.md) ne riportano però il contenuto delle celle e le Document Properties, quindi qui stanno la licenza e la riga di copyright di ciascun progetto, come le dà il suo file di licenza a quel commit.

| Progetto | Commit | Licenza | Copyright |
|---|---|---|---|
| [calamine](https://github.com/tafia/calamine) | `0ef498bae1df7bf57c8aebad521fef8f94262f25` | MIT | Copyright (c) 2016 Johann Tuffe |
| [csv-spectrum](https://github.com/max-mapper/csv-spectrum) | `d30e80f8b99d2eecb3778f1d7b9ed1cb425502ec` | BSD-2-Clause | nessun file di licenza; `package.json` dà la licenza e l'autore, max ogden |
| [IronCalc](https://github.com/ironcalc/IronCalc) | `f0558558699fb26f9549ffed305b0ed6c04c0ba1` | MIT OR Apache-2.0 | Copyright 2023 EqualTo GmbH; Copyright 2023 - Present IronCalc contributors; Copyright 2026 - Present IronCalc GmbH |
| [OpenSpout](https://github.com/openspout/openspout) | `945469571921fbff13a6095eb155f941049a01a5` | MIT (il codice fino a `cc42c1d`, da Spout, è Apache-2.0: `LICENSE-for-cc42c1d`) | Copyright (c) 2022 openspout |
| [PhpSpreadsheet](https://github.com/PHPOffice/PhpSpreadsheet) | `fe2bcf7a7b318884be4c94deee538739a3994e02` | MIT | Copyright (c) 2019-2026 PhpSpreadsheet Authors |
| [Apache POI](https://github.com/apache/poi) | `52401ba0d834014c098a60873f24022ee401df3f` | Apache-2.0 | Copyright 2003-2026 The Apache Software Foundation (`legal/NOTICE`) |
| [readxl](https://github.com/tidyverse/readxl) | `dec72cdb2b8f0dfb7a2c12e01039fdecaa5561da` | MIT | Copyright (c) 2026 readxl authors |

I testi delle licenze sono nei file di licenza dei progetti a quei commit.
