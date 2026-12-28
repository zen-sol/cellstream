---
name: Release
about: La checklist di un rilascio, da compilare prima del clic di pubblicazione (spec §13)
title: Release vX.Y.Z
labels: release
---

<!-- La checklist di "Checklist del rilascio" in docs/spec/v1/13-ci-cd-rilascio-e-distribuzione.md: se cambia lì, cambia qui. -->

- [ ] le soglie di §11 con `PASS` (`scripts/bench report`);
- [ ] il fuzzing senza crash nuovi;
- [ ] la tabella delle future function confrontata con l'ultima revisione di [MS-XLSX] 2.2.3, scaricata da `python scripts/future_functions.py` (uscita 0) (#101); una funzione che entra nella tabella ha una riga nel CHANGELOG (#576);
- [ ] i file che cellstream scrive aperti in Excel desktop con `powershell -ExecutionPolicy Bypass -File scripts/excel.ps1` (uscita 0): nessuno rifiutato o riparato, Value e Formule come li legge cellstream dopo un ricalcolo completo, salvo le differenze note di `scripts/excel-known.txt` (#50);
- [ ] lo zip di ogni artefatto caricato con `php -m`;
- [ ] i tempi e la memoria rimisurati in WSL2 con `scripts/bench release` (coi risultati in `bench/results/`; la memoria dei concorrenti si rimisura, con `scripts/bench memory --only='^(openspout|fgetcsv|phpspreadsheet) \S+ (M|L) '` e `scripts/bench private --only='^(openspout|fgetcsv) '`, solo se sono cambiati `bench/composer.lock`, la versione di PHP, i dataset o gli adattatori di `bench/src/`), e aggiornati i numeri di `docs/performance.md`, con versione e data, il grafico (`python -I scripts/readme_chart.py`) e le cifre citate nel README: a ogni versione con novità (0.x.0); in una di sole correzioni solo se una tocca la velocità o la memoria (decisione dell'utente, 2026-12-24);
- [ ] la Release in bozza controllata (binari, `SHA256SUMS`, attestazioni, stub).

Release in bozza: 
Run del tag: 
