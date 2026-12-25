## 17. Decisioni prese nella stesura

Lacune trovate scrivendo la spec, che nessun ticket copriva. Le prime due le ha decise lo sviluppatore; le altre sono default scelti in stesura, da rivedere qui se non convincono.

1. **Cell vuote con Style in lettura** (deciso dallo sviluppatore): compaiono in `cells()` ma non in `rows()`; le vuote ripetute in coda alla riga di ods si scartano (§9.0).
2. **Parole chiave da ods**: spazi tolti ai bordi di ogni `meta:keyword` prima dell'unione con `", "` (proposta di [Raccolta dei file di riferimento da Excel desktop](https://github.com/zen-sol/cellstream/issues/46), §5.6).
3. **Number Format predefiniti** per Date, DateTime e Duration scritte senza formato: ID 14, 22 e 46 (§5.1).
4. **Tipi data nel Core**: nostri e minimi, precisione al microsecondo, nessuna dipendenza (§5.1). Un `DateTimeInterface` PHP diventa sempre DateTime.
5. **Griglia in lettura**: xlsx e ods come Excel; Cell presente oltre la griglia = `Corrupt`; csv oltre gli indici dell'API = `LimitExceeded` avvelenante (§9.0).
6. **xlsx Strict**: `UnsupportedFormat` nella v1, con un'issue `futuro`. Superata nella Fase 11: si legge (§9.1).
7. **Error Value su ods** scritto nella forma di ODF 1.4, `office:value-type="error"` senza `table:formula`, da confermare con LibreOffice; `calcext:value-type="error"` resta il ripiego (§9.3, §16; [Grilling della Fase 6](https://github.com/zen-sol/cellstream/issues/348), Q23). Smentita dall'oracolo in [6.18](https://github.com/zen-sol/cellstream/issues/357): né l'una né l'altro si rileggono come errore, quindi la costante ha `table:formula="of:=#N/A"`, come in Excel.
8. **Nomi delle eccezioni dello stub**: ogni `\LogicException` dello stub diventa `InvalidUsage`, anche `sheet()` con un nome inesistente (era `\OutOfBoundsException`).
9. **Superficie PHP degli Style**: attributi tutti nullabili (null = default del File Format, coerente con la lettura), `Underline` come enum, rotazione in gradi da −90 a 90 più `verticalText` invece della codifica 0–180/255 di Excel.
10. **Visibilità degli Sheet**: esposta in lettura (dallo stub) e, dalla Fase 11 (11.7a), in scrittura (§9.0).
11. **`docProps/app.xml` e `\x05DocumentSummaryInformation`** non si scrivono: le otto proprietà della v1 non li richiedono. Dalla Fase 11 il primo si scrive con responsabile e azienda, il secondo con le proprietà di Office e le personalizzate (§5.6, [#827](https://github.com/zen-sol/cellstream/issues/827) 11.4a e 11.4b).
12. **Iteratori e `with()` nello stub**: `\Generator` diventa `\Iterator` e `with(mixed ...$changes)` diventa un parametro con nome per proprietà, perché ext-php-rs 0.16 non crea generatori e scarta in silenzio gli argomenti con nome di un variadico ([Grilling della Fase 7](https://github.com/zen-sol/cellstream/issues/466), Q2, Q15).
