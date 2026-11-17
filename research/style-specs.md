# Style e larghezze delle colonne nelle specifiche di xlsx, ods e xls

Risposta alla issue #19. Ricerca svolta il 2026-11-17 su fonti primarie:

- **ECMA-376 5ª edizione**, Parte 1 (PDF, dicembre 2016) e Parte 4 (schema XSD Transitional `sml.xsd`);
- **[MS-OI29500]** v20260818 (note di implementazione di Office, PDF);
- **[MS-XLS]** rev. 12.2 (PDF, 2025);
- **ODF 1.4** Parte 3 (HTML OASIS Standard e schema RELAX NG `OpenDocument-v1.4-schema.rng`, 6 ottobre 2025);
- pagine di supporto Microsoft per gli utenti finali.

Come richiede l'ADR 0001, non ho letto il codice sorgente né il codice di test di altre implementazioni. Le larghezze delle cifre nella §4.3 le ho misurate io, leggendo le tabelle `hmtx`/`hdmx` dei file TrueType installati in Windows con un parser scritto apposta: sono dati dei font, non logica di fogli di calcolo.

## In breve

| | xlsx (ECMA-376) | xls (BIFF8, [MS-XLS]) | ods (ODF 1.4) |
|---|---|---|---|
| Dove vivono gli Style | `xl/styles.xml`: tabelle `fonts`, `fills`, `borders`, `numFmts`, `cellStyleXfs`, `cellXfs`; la Cell punta a un `xf` con `s="n"` | Record nel Globals Substream: `Font`, `Format`, `XF`, `Style`, `Palette`, più `XFExt` dal 2007; la Cell punta a un XF con `ixfe` | `<style:style style:family="table-cell">` in `content.xml` (automatic) o `styles.xml` (common); la Cell punta per nome con `table:style-name` |
| Modello | Tabelle normalizzate referenziate per indice | Come xlsx, ma tutto dentro l'XF salvo font e formato | Proprietà in stile CSS/XSL-FO, ereditarietà per `style:parent-style-name` |
| Colori | ARGB, `theme`+`tint`, `indexed` (palette di 64), `auto` | Indice in una palette di **56** colori modificabile, più 8 colori fissi e alcuni colori di sistema; RGB pieno e theme solo in `XFExt` | Solo `#rrggbb` |
| Number Format | Stringa (`formatCode`) più ID predefiniti 0–49 impliciti | Stessa stringa (rimanda a ECMA §18.8.31), ID predefiniti impliciti | **Struttura XML** (`number:number-style`, `number:date-style`, …), non una stringa |
| Limiti principali | Excel: ≤ 65 430 `xf`, ≤ 65 491 font, 206 formati personalizzati caricabili | ≤ **4050** XF, ≤ 1022 font (meglio ≤ 510), formati personalizzati con ID 164–382 (≤ 392) | Nessun limite numerico nella specifica |
| Larghezza colonna | `width` in "caratteri" = multipli della **Maximum Digit Width** (MDW) del font Normal, **padding di 5 px incluso** | `coldx` in 1/256 di carattere (stessa unità; il padding non è specificato) | Lunghezza assoluta `style:column-width` (`cm`, `mm`, `in`, `pt`, `pc`, `px`) |

La conversione tra le larghezze di xlsx/xls e quelle di ods richiede **una sola metrica: la MDW in pixel del font Normal, a 96 dpi**. Microsoft non pubblica una tabella. La specifica dà un solo valore normativo d'esempio, Calibri 11 = 7 px, e un vecchio articolo KB ne implica un secondo, Arial 10 = 7 px. Gli altri valori si ricavano dalle metriche del font (§4.3), ma la regola di arrotondamento esatta di Excel non è documentata.

---

## 1. xlsx: ECMA-376 Parte 1 §18.8 (Styles) e note [MS-OI29500]

### 1.1 Struttura

La parte Styles (§12.3.20) contiene un `styleSheet` (§18.8.39) con tabelle referenziate per indice zero-based:

- `numFmts/numFmt` (§18.8.30–31): coppie `numFmtId` + `formatCode`;
- `fonts/font` (§18.8.22–23), `fills/fill` (§18.8.20–21), `borders/border` (§18.8.4–5);
- `cellStyleXfs/xf` (§18.8.9): gli XF dei *cell style* con nome (Normal, Good, Heading 1…), elencati in `cellStyles/cellStyle` (§18.8.7–8) con `name`, `xfId` e `builtinId`;
- `cellXfs/xf` (§18.8.10): gli XF applicati alle Cell. Il `xf` (§18.8.45, `CT_Xf`) ha gli attributi `numFmtId`, `fontId`, `fillId`, `borderId`, `xfId` (cioè il cell style genitore), `quotePrefix`, i flag `apply*` e i figli `alignment` e `protection`;
- `dxfs` (§18.8.15): formati "differenziali" per la formattazione condizionale e le tabelle (fuori perimetro per la v1);
- `colors` (§18.8.11) con `indexedColors` (§18.8.27) e `mruColors`.

La Cell indica il suo XF con l'attributo `s` di `c` (§18.3.1.4), che è un indice in `cellXfs`. La colonna lo indica con `col/@style` (§18.3.1.13).

Due note di Office semplificano la lettura:

- [MS-OI29500] §2.1.699 b / §2.1.700 b: *"In Office, only the cell xf record defines the formatting applied to a cell."* Per sapere l'aspetto di una Cell basta quindi leggere il `cellXfs[s]`; il genitore in `cellStyleXfs` serve solo a conservare il nome dello stile.
- §2.1.721: in `cellXfs` i flag `apply*` dicono se l'attributo resta "agganciato" al cell style genitore quando questo cambia. Non dicono se l'attributo vale. Default: `false` in `cellXfs`, `true` in `cellStyleXfs`.

Il **font Normal**, da cui dipende la larghezza delle colonne, è il font del `cellStyleXfs[xfId]` del `cellStyle` con `builtinId="0"`. In pratica è `fonts[0]`.

### 1.2 Attributi (dallo schema Transitional `sml.xsd`, Parte 4)

- **Font** (`CT_Font`): `name` (Office: 1–31 caratteri, §2.1.711), `sz` (punti, double), `b`, `i`, `strike`, `u` (`single`, `double`, `singleAccounting`, `doubleAccounting`, `none`), `vertAlign` (apice e pedice), `color`, `family` (0–5, §2.1.703), `charset`, `scheme` (`none`/`major`/`minor`: lega il font al tema), più `outline`, `shadow`, `condense` ed `extend`, che sono residui di Mac. Lo schema usa una `choice`, ma Excel pretende quest'ordine: `i, strike, condense, extend, outline, shadow, u, vertAlign, sz, color, name, family, charset, scheme` (§2.1.706). Si noti che `b` non compare in questo elenco, mentre la nota gemella su `rPr` (§2.1.674, Rich Text) inizia con `b, i, …`: con ogni probabilità `b` va per primo anche in `font`, ma conviene verificarlo con un oracolo.
- **Fill**: `patternFill` (§18.8.32) con `patternType` fra 19 valori (`none`, `solid`, `mediumGray`, `darkGray`, `lightGray`, `darkHorizontal`, …, `gray125`, `gray0625`; `ST_PatternType` §18.18.55), `fgColor` e `bgColor`; in alternativa `gradientFill` (§18.8.24, `linear`/`path` con `stop`). Excel riserva i primi due `fill`, che devono valere `none` e `gray125` (§2.1.705 b). Il "colore di sfondo" di una cella in tinta unita sta in **`fgColor`** con `patternType="solid"`.
- **Border** (`CT_Border`): lati `left`/`right` (o `start`/`end` nello Strict; Excel scrive `left`/`right`, §2.1.702 e §2.1.715), `top`, `bottom`, `diagonal` (con `diagonalUp` e `diagonalDown`) e `vertical`/`horizontal` (bordi interni). Ogni lato ha uno `style` fra 14 valori (`ST_BorderStyle` §18.18.3: `none`, `thin`, `medium`, `dashed`, `dotted`, `thick`, `double`, `hair`, `mediumDashed`, `dashDot`, `mediumDashDot`, `dashDotDot`, `mediumDashDotDot`, `slantDashDot`) e un `color`.
- **Alignment** (`CT_CellAlignment`, §18.8.1): `horizontal` (`general`, `left`, `center`, `right`, `fill`, `justify`, `centerContinuous`, `distributed`), `vertical` (`top`, `center`, `bottom`, `justify`, `distributed`; Excel usa `bottom` come default), `textRotation` (0–90 antiorario, 91–180 orario, 255 = verticale; §2.1.693 a), `wrapText`, `indent` (Excel ≤ 255), `relativeIndent`, `justifyLastLine`, `shrinkToFit`, `readingOrder` (0–2).
- **Protection** (`CT_CellProtection`, §18.8.33): `locked` (default **true** in Excel, §2.1.714) e `hidden` (default false). Hanno effetto solo se lo Sheet è protetto.
- **Number Format**: vedi §1.4.

### 1.3 Colori (`CT_Color`, descritto in §18.8.19)

Un colore ha cinque attributi: `auto`, `indexed` (indice in `indexedColors`, Excel ≤ 255), `rgb` (ARGB esadecimale, per esempio `FF1F4E79`), `theme` (indice nella `clrScheme` del tema, §20.1.6.2) e `tint` (da −1.0 a 1.0). La `tint` si applica alla luminanza HLS con HLSMAX = 255: se è negativa `Lum' = Lum·(1+tint)`, se è positiva `Lum' = Lum·(1−tint) + (HLSMAX − HLSMAX·(1−tint))`. Le formule sono date come esempio in §18.8.19.

Se un colore porta più attributi, Office applica la priorità `auto < indexed < rgb < theme` e conserva solo il tipo più alto (§2.1.694 e §2.1.704). La palette indicizzata predefinita ha 64 voci (§18.8.27): le 0–7 duplicano le 8–15, la 64 è "System Foreground" e la 65 "System Background". Excel accetta al massimo 64 `rgbColor` (§2.1.709).

Conseguenza per la lettura: per ottenere un RGB dai colori `theme` serve leggere anche la parte Theme (`xl/theme/theme1.xml`, DrawingML §20.1.6) e applicare la `tint`.

### 1.4 Number Format

- Gli ID 0–49 sono **impliciti** (§18.8.30): il file scrive `numFmtId` nell'`xf` ma non il `numFmt`. Alcuni dipendono dalla lingua dell'interfaccia. [MS-OI29500] §2.1.712 a corregge le stringhe con quelle che Excel usa davvero: 14 = `m/d/yyyy`, 22 = `m/d/yyyy h:mm`, 37–40 con `_)`, 47 = `mm:ss.0`.
- I formati personalizzati hanno un ID a scelta. Gli esempi della specifica e la prassi usano ID da 164 in su: la Parte 1 lo mostra negli esempi ma non lo impone; per xls invece [MS-XLS] lo impone (§2.3).
- Grammatica: §18.8.31 in prosa; [MS-OI29500] §2.1.712 b dà un'ABNF en-US e il limite `formatCode` < 255 caratteri.
- Limite di Excel: **206 formati personalizzati** caricabili. Excel salva anche file che ne hanno di più, ma poi non riesce a riaprirli (§2.1.713 g). La pagina "Excel specifications and limits" dice invece *"Between 200 and 250, depending on the language version"*.

### 1.5 Limiti (Excel, da [MS-OI29500]; lo standard non ne pone)

| Elemento | Limite | Fonte |
|---|---|---|
| `cellXfs/xf` | ≤ 65 430; insieme agli `xf` non predefiniti di `cellStyleXfs`, sempre ≤ 65 430 | §2.1.699 c, §2.1.700 |
| `cellStyles/cellStyle` | ≤ 65 430, nomi ≤ 255 caratteri e unici, `builtinId` 0–53 | §2.1.697–698 |
| `fonts/font` | 1–65 491 | §2.1.707 |
| `fills/fill`, `borders/border` | 1–65 430 | §2.1.705, §2.1.696 |
| `numFmt` personalizzati | 206 | §2.1.713 g |
| `col/@style` | 0–65 429 | §2.1.598 d |
| `col/@width` | 0–255 | §2.1.598 c |

La [pagina di supporto](https://support.microsoft.com/en-us/office/excel-specifications-and-limits-1672b34d-7043-467e-8e27-269d656771c3) indica numeri leggermente diversi: *"Unique cell formats/cell styles: 65,490"*, *"Unique font types: 1,024 global fonts available for use; 512 per workbook"*, *"Fill styles: 256"*, *"Line weight and styles: 256"*. Questi ultimi sembrano limiti dell'interfaccia o degli oggetti grafici, non del file. Per un writer conviene fidarsi dei limiti di [MS-OI29500], restando prudenti.

---

## 2. xls: [MS-XLS] (BIFF8)

### 2.1 Record

Tutti gli Style stanno nel **Globals Substream**, prima di ogni Sheet:

- **`Font`** (§2.4.122): `dyHeight` in twip (20–8191, cioè 1–409,55 pt), `fItalic`, `fStrikeOut`, `fOutline`, `fShadow`, `fCondense`, `fExtend`, `icv` (colore, deve essere un `IcvFont`), `bls` (peso: 400 normale, 700 grassetto; 100–1000), `sss` (normale, apice o pedice), `uls` (0x00 nessuno, 0x01 singolo, 0x02 doppio, 0x21 e 0x22 contabili), `bFamily` (0–5), `bCharSet`, `fontName`.
- **`Format`** (§2.4.126): `ifmt` + `stFormat` (XLUnicodeString di 1–255 caratteri). La grammatica è un'ABNF che rimanda esplicitamente a ECMA-376 §18.8.31, quindi la **stringa di Number Format è la stessa di xlsx**. Gli ID predefiniti sono quelli di ECMA §18.8.30 (`IFmt`, §2.5.165).
- **`XF`** (§2.4.353): `ifnt` (FontIndex), `ifmt`, `fLocked`, `fHidden` (protezione), `fStyle` (1 = cell style XF, 0 = cell XF), `f123Prefix` (equivale a `quotePrefix`), `ixfParent` (12 bit) e poi un `CellXF` (§2.5.20) o uno `StyleXF` (§2.5.249). Il `CellXF` contiene:
  - allineamento: `alc` (HorizAlign 0–7, gli stessi 8 valori di xlsx, §2.5.159), `fWrap`, `alcV` (VertAlign), `fJustLast`, `trot` (0–90, 91–180, 255: stessa codifica di xlsx, §2.5.289), `cIndent` (**≤ 15**, contro 255 in xlsx), `fShrinkToFit`, `iReadOrder`;
  - bordi: `dgLeft`, `dgRight`, `dgTop`, `dgBottom`, `dgDiag` (BorderStyle a 4 bit, §2.5.15, gli **stessi 14 stili** di xlsx con gli stessi codici 0–13), `icvLeft`, `icvRight`, `icvTop`, `icvBottom`, `icvDiag` (7 bit ciascuno), `grbitDiag`;
  - riempimento: `fls` (FillPattern a 6 bit, §2.5.127: gli **stessi 19 pattern** di xlsx, 0x00–0x12), `icvFore`, `icvBack` (7 bit);
  - flag `fAtr*` (equivalenti ai flag `apply*`) e `fHasXFExt`.
- **`Style`** (§2.4.269): dà un nome a un cell style XF, predefinito (`BuiltInStyle`) o utente (≤ 255 caratteri).
- **`Palette`** (§2.4.188): `ccv` **deve valere 56**, seguito da 56 `LongRGB`.
- **`XFExt`** (§2.4.355) con `XFCRC` (§2.4.354): sono estensioni Future Record di Excel 2007+. Per ogni XF un array di `ExtProp` (§2.5.108) porta colori pieni (`FullColorExt`, §2.5.155: indice, RGBA o tema, più `nTintShade`) per primo piano e sfondo del riempimento, i cinque bordi e il testo; il gradiente; lo schema del font; un indent fino a 250. Un lettore BIFF8 "puro" li può ignorare. `XFCRC` contiene un checksum degli XF: serve a scoprire se un programma più vecchio ha modificato gli XF senza aggiornare le estensioni.

### 2.2 Colori: la palette di BIFF8

La tabella dei colori `Icv` (§2.5.161) ha questa struttura:

- `0x00`–`0x07`: 8 colori fissi (nero, bianco, rosso, verde, blu, giallo, magenta, ciano);
- `0x08`–`0x3F`: **56 colori di palette**, cioè `rgColor[0..55]` del record `Palette` se presente, altrimenti la palette predefinita tabulata in §2.5.161. Coincide con `indexedColors` 8–63 di xlsx;
- `0x40` primo piano di sistema, `0x41` sfondo di sistema, `0x4D`–`0x4F` colori dei grafici, `0x51` testo dei tooltip, `0x7FFF` colore automatico del font.

I colori di un XF (`IcvXF`, §2.5.164) devono valere 0x01–0x3F, 0x40 o 0x41, e non dovrebbero essere ≤ 0x07. Quelli di un font (`IcvFont`, §2.5.163) devono valere 0x08–0x3F, 0x51 o 0x7FFF.

**Conseguenza:** un Workbook xls può usare al massimo **56 colori RGB distinti**, condivisi da font, riempimenti e bordi. Per scrivere un Workbook con più colori bisogna approssimare al colore più vicino della palette. In alternativa si scrive anche `XFExt` con l'RGB esatto, che però leggono solo Excel 2007 e successivi.

### 2.3 Limiti

| Elemento | Limite | Fonte |
|---|---|---|
| XF totali (cell e style) | **16 ≤ n ≤ 4050**; i primi 16 sono fissi: 0 = Normal, 1–14 = outline di righe e colonne, 15 = formato di cella predefinito | `XFCRC.cxfs` §2.4.354, `XFExt.ixfe` §2.4.355, ABNF `XFS = 16*XF [XFCRC 16*4050XFExt]`, `XFIndex` §2.5.282 |
| Cell style XF | Ordinati **alfabeticamente per nome localizzato** dopo i primi 16 | §2.5.282 |
| XF di una Cell (`IXFCell`) | ≥ 15 oppure 0 (= ignora) | §2.5.168 |
| Font | `ifnt` ≤ 1022 (SHOULD ≤ 510); **l'indice 4 non esiste**: sotto 4 è zero-based, sopra è one-based; i primi 4 Font sono obbligatori (predefinito, grassetto, corsivo, grassetto corsivo) | `FontIndex` §2.5.129 |
| Format personalizzati | `ifmt` personalizzato fra **164 (0xA4) e 392 (0x188)**, SHOULD ≤ 382 (0x17E). Il record `Format` è ammesso anche negli intervalli 5–8, 23–26, 41–44 e 63–66 (ID predefiniti dipendenti dalla lingua): al massimo circa 219 formati personalizzati | `IFmt` §2.5.165, `Format` §2.4.126 |
| Stringa del formato | 1–255 caratteri | §2.4.126 |
| Colori | 56 di palette + 8 fissi | §2.4.188, §2.5.161 |
| Indent | ≤ 15 (≤ 250 via `XFExt`) | §2.5.20, §2.5.108 |
| Nome di uno Style | ≤ 255 caratteri | §2.4.269 |

---

## 3. ods: ODF 1.4 Parte 3

### 3.1 Struttura

Uno Style di Cell è un `<style:style style:family="table-cell">` (§16.2). Può essere un *common style* con nome visibile all'utente, dentro `<office:styles>` in `styles.xml` (§3.15.2), o un *automatic style*, dentro `<office:automatic-styles>` in `content.xml` (§3.15.3). Lo Style eredita da `style:parent-style-name`, e il default della famiglia sta in `<style:default-style>` (§16.4). La Cell lo indica **per nome** con `table:style-name` (§19.730); la colonna con `table:default-cell-style-name` (§19.619) sul `<table:table-column>` (§9.1.6).

In `content.xml` gli automatic style **precedono** `<office:body>`. Per la Streaming Read è una buona notizia, perché gli Style si conoscono prima delle righe. Per la Streaming Write è un vincolo: tutti gli Style devono essere noti, o scritti in un file temporaneo, prima di scrivere le righe (vedi Domande aperte).

### 3.2 Attributi

Le proprietà sono attributi in stile XSL-FO, divisi fra tre elementi figli:

- **`<style:table-cell-properties>`** (§17.18):
  - `fo:background-color` (§20.182: `transparent` o colore);
  - `fo:border` e `fo:border-top/-bottom/-left/-right` (§20.183): stringa come in XSL §7.29.3, per esempio `0.06pt solid #000000`, cioè spessore assoluto + stile + colore;
  - `style:border-line-width*` (§20.248): le tre larghezze dei bordi `double`;
  - `style:diagonal-tl-br` e `style:diagonal-bl-tr`;
  - `style:vertical-align` (§20.396.2: `top`, `middle`, `bottom`, `automatic`);
  - `style:rotation-angle` (§20.347), `fo:wrap-option` (§20.230), `style:shrink-to-fit`;
  - `style:text-align-source` (§20.364: `fix` oppure `value-type`, che corrisponde al `general` di Excel);
  - `style:repeat-content` (corrisponde a `fill`);
  - `style:cell-protect` (§20.253: `none`, `protected`, `formula-hidden`, `protected formula-hidden`, `hidden-and-protected`; valutato solo se la tabella è protetta);
  - `fo:padding*`.
- **`<style:paragraph-properties>`**: `fo:text-align` (§20.223) per l'allineamento orizzontale; `fo:margin-left` per il rientro, che è quindi una **lunghezza assoluta** e non un numero di livelli.
- **`<style:text-properties>`** (§16.29.29): `style:font-name` (§20.277, rimanda a una `<style:font-face>` §16.23) o `fo:font-family` (§20.189), `fo:font-size` (§20.190), `fo:font-weight` (§20.193), `fo:font-style` (§20.191), `fo:color` (§20.187), `style:text-underline-style` (§20.390), `style:text-line-through-style` (§20.373).

Mancano i pattern di riempimento come `gray125` (esiste solo un `<style:background-fill>`). Non ci sono temi né `tint`. I bordi non hanno stili enumerati come `mediumDashDot`: hanno uno spessore libero più lo stile CSS.

### 3.3 Colori

Il tipo `color` (§18.3.9) è soltanto `#rrggbb` (pattern RNG `#[0-9a-fA-F]{6}`): niente alfa, niente indici, niente tema. Da xlsx a ods serve quindi risolvere `theme`+`tint` e `indexed` in RGB. Da ods a xls serve approssimare alla palette.

### 3.4 Number Format: i data style

ods **non usa una stringa di formato**. Un data style (§16.29) è un elemento XML strutturato: `<number:number-style>` (§16.29.2) con figli `<number:number>`, `<number:scientific-number>`, `<number:fraction>`, `<number:text>`…, oppure `<number:currency-style>`, `<number:percentage-style>`, `<number:date-style>` (con `<number:day>`, `<number:month>`, `<number:year>`…), `<number:time-style>`, `<number:boolean-style>` o `<number:text-style>`. Le sezioni condizionali (positivo, negativo, zero) si ottengono con `<style:map>` (§16.3) verso altri data style. Lo Style della Cell indica il proprio data style con `style:data-style-name` (§19.473.3).

**Conseguenza:** un Number Format espresso come stringa Excel va **tradotto** in XML e viceversa, con un parser della grammatica di §18.8.31. È il pezzo più costoso degli Style per ods.

### 3.5 Limiti

La specifica ODF non fissa alcun limite al numero di Style, font o data style. Gli eventuali limiti sono dei programmi (LibreOffice ne ha, ma vanno cercati nella sua documentazione o nel suo bug tracker, mai nel sorgente).

---

## 4. Larghezza delle colonne

### 4.1 xlsx

ECMA-376 Parte 1 **§18.3.1.13** (`col/@width`):

> *"Column width measured as the number of characters of the maximum digit width of the numbers 0, 1, 2, ..., 9 as rendered in the normal style's font. There are 4 pixels of margin padding (two on each side), plus 1 pixel padding for the gridlines."*

Le tre formule della specifica (MDW = Maximum Digit Width in pixel):

```
width  = Truncate([{chars} * MDW + 5] / MDW * 256) / 256          # caratteri -> valore nel file
pixels = Truncate(((256 * width + Truncate(128 / MDW)) / 256) * MDW) # valore nel file -> pixel
chars  = Truncate((pixels - 5) / MDW * 100 + 0.5) / 100            # pixel -> caratteri mostrati all'utente
```

Esempio normativo: *"Using the Calibri font as an example, the maximum digit width of 11 point font size is 7 pixels (at 96 dpi)"*. 8 caratteri danno `width = 8.7109375`, cioè 61 px.

Il valore nel file **include il padding**: è l'unità che Excel mostra all'utente (8,43) più 5 px convertiti in caratteri. L'esempio di §18.3.1.13, `width="9.140625"`, corrisponde a 8,43 caratteri: 8,43·7 + 5 = 64,01 → Truncate(64,01/7·256)/256 = 9,140625 → 64 px.

[MS-OI29500] **§2.1.598 f** riporta la formula che Office usa davvero:

```
width = Truncate((((NoC * MDW + PP) + ((NoC * MDW + PP) MOD 8)) - PP) / MDW * 256) / 256
```

dove NoC è il numero di caratteri e PP il padding. Il termine `MOD 8` rimanda all'articolo KB 214123 / 73591 "How Column Widths Are Determined in Excel" (oggi ritirato da Microsoft Learn; [copia d'archivio di Microsoft](https://ftp.zx.net.nz/pub/archive/ftp.microsoft.com/MISC/KB/en-us/73/591.HTM)): la larghezza standard viene *"rounded up to the nearest multiple of 8 pixels"*. Infatti 8·7 + 5 = 61 → 64 px → 8,43 caratteri, cioè la larghezza standard di Calibri 11. Presa alla lettera, però, la formula non arrotonda al multiplo di 8 successivo, perché somma il resto invece del complemento. Va verificata con un oracolo (Domande aperte).

Default dello Sheet (**§18.3.1.81** `sheetFormatPr`): `baseColWidth` è un numero di caratteri **senza** padding (default 8); `defaultColWidth` è *"baseColumnWidth + {margin padding (2 pixels on each side, totalling 4 pixels)} + {gridline (1pixel)}"*. La specifica somma caratteri e pixel senza dire come convertirli: si intende la conversione con la MDW. Limiti di Office: `baseColWidth` ≤ 255, `defaultColWidth` < 65 536 (§2.1.650); `width` fra 0 e 255 (§2.1.598 c). Il limite per l'utente è *"Column width: 255 characters"* (pagina dei limiti).

### 4.2 xls

[MS-XLS] **§2.4.53 `ColInfo`**: `coldx` è *"the column width in units of 1/256th of a character width. Character width is defined as the maximum digit width of the numbers 0, 1, 2, ... 9 as rendered in the Normal style's font"*. È la stessa unità di xlsx moltiplicata per 256, in un intero a 16 bit (massimo ≈ 255,99). La specifica **non dice** se `coldx` includa i 5 px di padding come `width` di xlsx; per coerenza fra i due formati è probabile, ma va verificato con un oracolo. Ci sono anche `fUserSet`, `fBestFit`, `fHidden` e `ixfe` (lo Style della colonna). **§2.4.89 `DefColWidth`**: `cchdefColWidth` è un numero intero di caratteri ≤ 255, e corrisponde a `baseColWidth`. In BIFF8 non c'è un equivalente di `defaultColWidth` frazionario.

### 4.3 ods

ODF 1.4 **§20.254 `style:column-width`**, dentro `<style:table-column-properties>` (§17.16): *"a fixed width for a column"*, di tipo `positiveLength` (§18.3.27), con il pattern RNG `([0-9]*[1-9][0-9]*(\.[0-9]*)?|…)((cm)|(mm)|(in)|(pt)|(pc)|(px))`. Esistono anche `style:rel-column-width` (§20.338, larghezza proporzionale `n*`) e `style:use-optimal-column-width` (§20.393, adattamento automatico). Le unità sono quelle di XSL §5.9.13. `px` è ammesso ma dipende dal dispositivo, quindi un writer dovrebbe usare `cm`, `in` o `pt`.

### 4.4 Conversione e metriche necessarie

Tutte le larghezze di xlsx e xls passano dai **pixel a 96 dpi**, quindi la conversione richiede **solo la MDW del font Normal** a quella risoluzione:

```
xlsx/xls -> ods:  px = Truncate(((256*width + Truncate(128/MDW)) / 256) * MDW);  lunghezza = px * 0.75 pt  (= px/96 in)
ods -> xlsx/xls:  px = lunghezza_in_pt / 0.75;  width = Truncate(px / MDW * 256) / 256      (coldx = width * 256)
```

La seconda riga si ricava dalla prima ed è coerente con l'esempio della specifica: 64 px → 9,140625.

**Non esiste una tabella pubblica ufficiale delle MDW.** Le uniche fonti Microsoft sono l'esempio di §18.3.1.13 (Calibri 11 → 7 px) e il KB 214123/73591, dove con Normal in Arial la larghezza 8,5 diventa *"8.57 or 65 pixels"*. Da (65 − 5)/7 = 8,57 si ricava che anche Arial 10 ha MDW = 7. Le altre MDW si calcolano dalle metriche del font, con la larghezza di avanzamento della cifra più larga:

```
MDW ≈ advance_max_digit * (punti * 96/72) / unitsPerEm
```

Le misure che seguono le ho fatte sui file TTF di Windows 11, leggendo `hmtx` e `hdmx`:

| Font | Avanzamento delle cifre (unità/em) | MDW teorica a 96 dpi | MDW di Excel |
|---|---|---|---|
| Calibri 11 (Normal di Excel 2007–2021) | 1038/2048, tutte uguali | 7,43 px | **7** (ECMA §18.3.1.13) |
| Arial 10 (Normal di Excel 97–2003) | 1139/2048, tutte uguali | 7,42 px; tabella hinted `hdmx` a 13 ppem: 7 | **7** (dedotto dal KB) |
| Arial 11 | 1139/2048 | 8,16 px; `hdmx` a 15 ppem: 8 | 8 (non verificato) |
| Times New Roman 11 | 1024/2048 | 7,33 px | 7 (non verificato) |
| Liberation Sans 10 (LibreOffice) | Progettato *"metric compatible"* con Arial ([README del progetto](https://github.com/liberationfonts/liberation-fonts)), quindi 1139/2048 | 7,42 px | 7 (se Excel la rendesse come Arial) |
| Aptos Narrow 11 (Normal di Microsoft 365 dal 2023, secondo fonti secondarie) | Non installato qui | ? | ? |

Le due MDW verificate sono compatibili con un troncamento della MDW teorica. La regola esatta (troncamento, arrotondamento, hinting di GDI a ppem intero) **non è documentata**. Per i font senza `hdmx`, come Calibri, l'hinting lo calcola il rasterizzatore a runtime. La MDW dipende anche dai dpi: a 120 dpi o 144 dpi (scaling al 125% o 150%) Excel ottiene un'altra MDW e quindi altri pixel. I file restano in caratteri e il valore in caratteri non cambia, ma la lunghezza assoluta corrispondente cambia. Per una conversione deterministica cellstream deve **fissare 96 dpi e una tabella di MDW propria**, come fa la specifica nel suo esempio.

---

## 5. Corrispondenze fra i tre File Format

| Attributo | xlsx | xls | ods | Perdita di informazione |
|---|---|---|---|---|
| Nome e dimensione del font | `name`, `sz` (pt) | `fontName`, `dyHeight` (twip) | `style:font-name`, `fo:font-size` | Nessuna |
| Grassetto, corsivo, barrato | `b`, `i`, `strike` | `bls` 700, `fItalic`, `fStrikeOut` | `fo:font-weight`, `fo:font-style`, `style:text-line-through-style` | Nessuna |
| Sottolineato | 4 tipi | 4 tipi | `style:text-underline-style` (+ `-type` singolo/doppio) | I tipi "contabili" non esistono in ods |
| Colore | ARGB / theme+tint / indexed | 56 di palette (+ `XFExt`) | `#rrggbb` | Verso xls: approssimazione; verso ods: risoluzione del tema |
| Riempimento | 19 pattern + gradiente | 19 pattern (+ gradiente in `XFExt`) | Solo tinta unita (o immagine o riempimento grafico) | I pattern si perdono in ods |
| Bordi | 14 stili enumerati | Gli stessi 14 | Spessore + stile CSS + colore | Mappatura approssimata con ods |
| Allineamento orizzontale | 8 valori | Gli stessi 8 | `fo:text-align` + `text-align-source` + `repeat-content` | `centerContinuous` e `distributed` non hanno equivalente esatto |
| Allineamento verticale | 5 | 5 | 4 (`automatic` invece di `justify`/`distributed`) | Lieve |
| Rotazione | 0–180, 255 | Uguale | `style:rotation-angle` (gradi) | Il testo verticale (255) è da mappare |
| A capo, riduci per adattare | `wrapText`, `shrinkToFit` | `fWrap`, `fShrinkToFit` | `fo:wrap-option`, `style:shrink-to-fit` | Nessuna |
| Rientro | Livelli (≤ 255) | Livelli (≤ 15) | Lunghezza assoluta | Richiede una larghezza per livello (non specificata) |
| Number Format | Stringa + ID | Stringa + ID | XML strutturato | Da tradurre |
| Protezione | `locked`, `hidden` | `fLocked`, `fHidden` | `style:cell-protect` | Corrispondenza quasi 1:1 |
| Larghezza colonna | Caratteri (MDW, + 5 px) | 1/256 di carattere | Lunghezza assoluta | Serve la MDW |

---

## Domande aperte

1. **Formula `MOD 8` di [MS-OI29500] §2.1.598 f.** Così com'è scritta non coincide con il "rounded up to the nearest multiple of 8 pixels" del KB. Si verifica con un oracolo a scatola chiusa: si fanno scrivere a Excel colonne di larghezza 1–20 caratteri con Calibri 11 e Arial 10 e si leggono i `width`.
2. **`coldx` in xls include il padding di 5 px come `width` di xlsx?** [MS-XLS] non lo dice. Si verifica salvando lo stesso Workbook da Excel in xls e in xlsx.
3. **Regola di arrotondamento della MDW** (troncamento della larghezza teorica oppure hinting a ppem intero) e **MDW di Aptos Narrow 11**, il default attuale di Microsoft 365. Aptos non è installato qui. Prima di fissare la tabella delle MDW serve un oracolo, o almeno il file del font.
4. **Come LibreOffice converte le larghezze** quando apre o salva xlsx: quale MDW assume per Liberation Sans e Carlito. Se ne può cercare traccia solo nella documentazione e nel bug tracker, non nel sorgente.
5. **Streaming Write di ods:** gli automatic style vanno prima di `<office:body>`. Restano due strade: scrivere le righe in un file temporaneo e poi comporre `content.xml`, oppure dichiarare in anticipo tutti gli Style come common style in `styles.xml`, che nel ZIP è una parte separata e si può scrivere per ultima. La seconda tiene la memoria limitata agli Style distinti senza file temporanei. Va deciso nel ticket sulla scrittura ods.
6. **Limiti contraddittori di Excel per xlsx** (65 430 secondo [MS-OI29500] contro 65 490 della pagina dei limiti; 65 491 font contro "512 per workbook"): il writer dovrebbe fermarsi al valore più basso per ciascuno?
7. **Gestione dei colori `theme` in lettura:** risolverli in RGB (richiede la parte Theme e l'algoritmo della `tint`) oppure esporli come riferimento al tema?

## Implicazioni per il perimetro degli Style della v1

- **Un nucleo comune ai tre File Format esiste ed è ampio**: font (nome, dimensione, grassetto, corsivo, sottolineato singolo o doppio, barrato, colore RGB), riempimento in tinta unita, bordi sui quattro lati con stile e colore, allineamento orizzontale e verticale, a capo, rotazione, protezione e Number Format. xlsx e xls condividono anche le **enumerazioni identiche** di bordi (14), pattern (19) e allineamenti (8+5): la loro codifica è quasi una traduzione 1:1.
- **Il Number Format come stringa in sintassi Excel** è la scelta naturale per l'API: xlsx e xls lo memorizzano già così. ods richiede un traduttore bidirezionale stringa ↔ `number:*-style`, che è il costo maggiore. Per la v1 si può limitarlo alle forme comuni (numeri, percentuali, date e ore, testo) e far fallire esplicitamente le altre in scrittura ods.
- **xls è il formato più restrittivo**: 4050 XF, 56 colori, rientro ≤ 15, circa 219 formati personalizzati. In Streaming Write lo Style deduplicato va contato. Superati i limiti si fallisce, oppure si approssima solo il colore. In lettura gli Style di xls stanno tutti nel Globals Substream prima degli Sheet, quindi non pesano sul Memory Budget più di quanto valgono.
- **I colori dell'API dovrebbero essere RGB**. Il tema e la palette sono dettagli di codifica: si risolvono in lettura e si approssimano (xls) in scrittura.
- **Da escludere dalla v1**: gradienti, pattern diversi da `solid`/`none` (non esistono in ods), `dxfs` e formattazione condizionale, stili di tabella, cell style con nome (Office usa comunque solo l'XF della Cell), temi, Rich Text dentro gli Style.
- **Larghezza delle colonne**: l'unità più naturale per l'API è quella che l'utente vede in Excel, cioè i caratteri (8,43). Si converte in `width`/`coldx` con le formule di §18.3.1.13 e in ods con la MDW di una **tabella interna** a 96 dpi. Finché le Domande aperte 1–3 non sono chiuse da un oracolo, si può partire con MDW = 7 per Calibri 11, Arial 10 e Liberation Sans 10 e con la regola "MDW = troncamento della larghezza teorica" per gli altri font. Le larghezze convertite da e verso ods saranno approssimate al pixel, e va documentato.
