---
name: Release
about: La checklist di un rilascio, da compilare prima del clic di pubblicazione (spec §13)
title: Release vX.Y.Z
labels: release
---

<!-- La checklist di "Checklist del rilascio" in docs/spec/v1/13-ci-cd-rilascio-e-distribuzione.md: se cambia lì, cambia qui. -->

- [ ] le soglie di §11 con `PASS` (`scripts/bench report`);
- [ ] il fuzzing senza crash nuovi;
- [ ] la tabella delle future function confrontata con l'ultima revisione di [MS-XLSX] 2.2.3, scaricata da `python scripts/future_functions.py` (uscita 0) (#101);
- [ ] lo zip di ogni artefatto caricato con `php -m`;
- [ ] i numeri del README aggiornati;
- [ ] la Release in bozza controllata (binari, `SHA256SUMS`, attestazioni, stub).

Release in bozza: 
Run del tag: 
