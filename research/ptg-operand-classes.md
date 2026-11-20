# Classi degli operandi Ptg nel compilatore xls

Ricerca per l'issue [#98](https://github.com/zen-sol/cellstream/issues/98), emersa dal grilling della Fase 3 ([#97](https://github.com/zen-sol/cellstream/issues/97)).

**Domanda.** Con quali regole un compilatore di formule BIFF8 sceglie la classe di ogni Ptg (reference, value, array)? Da dove si ricavano, per ogni funzione di Ftab, l'arità, la classe attesa da ogni parametro e la classe di ritorno? Restano da chiarire anche `PtgFunc` e `PtgFuncVar`, le `PtgAttr` di IF/CHOOSE/SUM e i tre limiti di [MS-XLS] 2.5.198.104.

**Fonti** (solo quelle ammesse dall'[ADR 0001](../docs/adr/0001-clean-room-implementation.md)):

- [MS-XLS] v20250819, copia locale `cellstream-research/specs/MS-XLS.txt` (e `.pdf`);
- ECMA-376 Parte 1, quinta edizione, copia locale `specs/ecma376-1/ECMA-376-1.txt`, §18.17 (formule di SpreadsheetML);
- la pagina di supporto Microsoft [Formula compatibility issues in Excel](https://support.microsoft.com/en-us/office/formula-compatibility-issues-in-excel-37224100-8f79-45de-b43a-7fa28c6c15c4).

Non è stato aperto alcun sorgente né alcun test di altre implementazioni.

## In breve

1. **[MS-XLS] non contiene un algoritmo per la scelta delle classi.** Contiene un *vincolo di validità*: per ogni nodo dell'albero si stabilisce se è `VALUE_TYPE`, e le posizioni `val` della grammatica devono esserlo, quelle `ref` no (2.5.198.104). Ne segue che:
   - una posizione `ref` vuole la classe reference;
   - una posizione `val` accetta value **o** array, e la spec non dice quale scegliere;
   - una posizione `ref / val` accetta qualunque classe.
2. **Ftab dà l'indice, l'arità e la distinzione `ref`/`val` di ogni parametro**, ma non distingue value da array e non dà la classe di ritorno. Dalle regole `params-fixed` e `params-variable` in coda a 2.5.198.17 si ricava, per ogni funzione, se si scrive con `PtgFunc` o con `PtgFuncVar`. Lo script [`ftab.py`](ptg-operand-classes/ftab.py) estrae le 373 funzioni nel file [`ftab.tsv`](ptg-operand-classes/ftab.tsv).
3. **ECMA-376 §18.17.2 elenca gli argomenti delle funzioni che "accettano un intervallo"**, cioè quelli su cui non si fa l'intersezione implicita. È la fonte pubblica più vicina alla distinzione value/array. Incrociato con Ftab indica 24 funzioni con parametri `val` che accettano un intervallo (SUMPRODUCT, MMULT, TRANSPOSE, CORREL…): sono le candidate alla classe array. È un'**ipotesi da verificare in Excel**, non una regola scritta.
4. **Le `PtgAttrIf`/`Goto`/`Choose`/`Sum` sono facoltative per la grammatica**: IF e CHOOSE si possono scrivere come `params-variable PtgFuncVar`, SUM come `PtgFuncVar`. Nessuna fonte dice se Excel le pretende. Va verificato.
5. **I tre limiti sono definiti con precisione** (§6): la dimensione pesata conta pesi fissi per i riferimenti, l'annidamento conta i nodi `function-call` sul cammino verso ogni foglia, `OPERAND_COUNT` è la profondità massima della pila di valutazione.
6. Nella spec ci sono **tre punti incoerenti**:
   - il nodo `expression PtgAttrSum` risulta non `VALUE_TYPE`;
   - gli offset di `PtgAttrChoose` hanno due basi diverse;
   - `PtgAreaErr3d` pesa 16 dove `PtgArea3d` pesa 15.

## 1. Le classi nella codifica

- `PtgDataType` (2.5.198.44) ha tre valori: `REFERENCE` = 1 ("a reference to a range"), `VALUE` = 2 ("a single value of a simple type"), `ARRAY` = 3 ("an array of values").
- Le Ptg con un campo `type` hanno 5 bit di `ptg`, 2 bit di `type` e 1 bit riservato (per esempio `PtgRef`, 2.5.198.84). Il primo byte è quindi `ptg | type << 5`. La tabella di 2.5.198.25 lo conferma:

| Ptg | Reference | Value | Array |
|---|---|---|---|
| `PtgArray` | — | 0x40 | 0x60 |
| `PtgFunc` | 0x21 | 0x41 | 0x61 |
| `PtgFuncVar` | 0x22 | 0x42 | 0x62 |
| `PtgName` | 0x23 | 0x43 | 0x63 |
| `PtgRef` | 0x24 | 0x44 | 0x64 |
| `PtgArea` | 0x25 | 0x45 | 0x65 |
| `PtgMemArea`, `PtgMemErr`, `PtgMemNoMem`, `PtgMemFunc` | 0x26–0x29 | 0x46–0x49 | 0x66–0x69 |
| `PtgRefErr`, `PtgAreaErr`, `PtgRefN`, `PtgAreaN` | 0x2A–0x2D | 0x4A–0x4D | 0x6A–0x6D |
| `PtgNameX`, `PtgRef3d`, `PtgArea3d`, `PtgRefErr3d`, `PtgAreaErr3d` | 0x39–0x3D | 0x59–0x5D | 0x79–0x7D |

- Per `PtgArray` il campo `type` "MUST be 2 or 3" (2.5.198.32): una costante matrice non è mai reference.
- Costanti (`PtgInt`, `PtgNum`, `PtgStr`, `PtgBool`, `PtgErr`, `PtgMissArg`) e operatori non hanno classe. Sono sempre `VALUE_TYPE` (2.5.198.104, regole delle foglie).
- La parte descrittiva (2.2.2.2) parla di **due** classi: value class, che "represents a single value or array of values" (2.2.2.2.1), e reference class, i cui riferimenti "are not de-referenced" (2.2.2.2.2). L'esempio normativo è `A1+1`: A1 si scrive come `PtgRef` di classe value perché `PtgAdd` vuole operandi value. Il significato della classe array (3) è detto solo in 2.5.198.44.

## 2. Il vincolo di validità: `VALUE_TYPE` (2.5.198.104)

Questa è l'unica regola normativa sulle classi. La spec la applica all'albero sintattico della grammatica `Rgce`, dal basso verso l'alto.

**Foglie**

- Sono `VALUE_TYPE`:
  - costanti, `PtgArray`, `PtgRefErr`/`PtgAreaErr`/`PtgRefErr3d`/`PtgAreaErr3d`, le Elf V;
  - tutti gli operatori unari e binari di valore (`PtgUplus`…`PtgNe`).
- Sono `VALUE_TYPE` **se e solo se il campo `type` vale value o array**: `PtgName`, `PtgRef`, `PtgArea`, `PtgRefN`, `PtgAreaN`, `PtgNameX`, `PtgRef3d`, `PtgArea3d`, `PtgFunc`, `PtgFuncVar` e le quattro Mem.
- Tutte le altre foglie non sono `VALUE_TYPE`, comprese le `PtgAttr*` e gli operatori di riferimento `PtgIsect`/`PtgUnion`/`PtgRange`.

**Nodi interni**

- Un nodo con un solo figlio eredita dal figlio.
- Un nodo con un figlio mem-ptg, operatore, `PtgAttrSum`, `PtgFunc` o `PtgFuncVar` eredita **da quel figlio**: per una chiamata di funzione decide il campo `type` della `PtgFunc`/`PtgFuncVar`.
- Un nodo della regola `val` MUST essere `VALUE_TYPE`; uno della regola `ref` MUST NOT.

**Dove compaiono `val` e `ref`**

- `unary-expression = val unary-operator` e `binary-value-expression = 2val binary-value-operator`: gli operandi degli operatori di valore devono essere value o array.
- `binary-reference-expression = 2ref binary-reference-operator`: gli operandi di `:`, `,` (unione) e spazio (intersezione) devono essere di classe reference. Il nodo risultante non è `VALUE_TYPE` perché `PtgRange`/`PtgUnion`/`PtgIsect` non lo sono.
- I parametri delle funzioni seguono l'ABNF di Ftab (§3).

**Vincoli sulla radice, per contenitore**

| Contenitore | Vincolo sulla radice | Sezione |
|---|---|---|
| `CellParsedFormula` (Formula di cella) | MUST essere `VALUE_TYPE` | 2.5.198.3 |
| `CFParsedFormulaNoCCE`, `CFVOParsedFormula`, `PivotParsedFormula` | MUST essere `VALUE_TYPE` | 2.5.198.6, .7, .24 |
| `DVParsedFormula` | `VALUE_TYPE`, tranne il caso lista (`valType` = 3) che MUST NOT | 2.5.198.9 |
| `ParameterParsedFormula` | MUST NOT essere `VALUE_TYPE` | 2.5.198.23 |
| `NameParsedFormula`, `SharedParsedFormula`, `ArrayParsedFormula` | nessun vincolo | 2.5.198.21, .118, .1 |

Per cellstream conta solo la prima riga: in una cella `=A1` si scrive `PtgRef` 0x44 (o 0x64), mai 0x24. Una `=A1:A3` si scrive `PtgArea` value o array. Con 0x45 Excel dovrebbe fare l'intersezione implicita (ECMA-376 §18.17.2, vedi §5).

**Cosa ne segue per il compilatore** (deduzione dalle regole sopra, non testo della spec):

| Posizione nell'albero | Classi ammesse dalla spec | Scelta |
|---|---|---|
| operando di `+ - * / ^ & = <> < <= > >=`, unario, `%` | value, array | **non specificata** |
| operando di `:` `,` spazio | reference | obbligata |
| parametro `ref` di Ftab | reference | obbligata |
| parametro `val` di Ftab | value, array | **non specificata** |
| parametro `ref / val` di Ftab | reference, value, array | **non specificata** |
| radice di una Formula di cella | value, array | **non specificata** |
| `type` della `PtgFunc`/`PtgFuncVar` stessa | come la posizione in cui sta la chiamata | per le funzioni che non restituiscono riferimenti, reference non ha senso: lo dice ECMA (§5), non [MS-XLS] |

## 3. Ftab: indice, arità, `ref`/`val`, `PtgFunc` o `PtgFuncVar`

- **Indice e parametri.** 2.5.198.17 dà, per ogni `iftab`, il nome e una regola ABNF `xxx-params` fatta di `val`, `ref`, `(ref / val)`, opzionali `[...]` e ripetizioni `*N(...)`. Per esempio:
  - `sum-params = (ref / val), *29(ref / val)`;
  - `offset-params = ref, val, val, *2(val)`;
  - `getpivotdata-params = (ref / val), (ref / val), [val, [val, *13(val, val)]]`, dove la ripetizione è a coppie.
- **Funzioni senza parametri.** Il testo dice "This function takes no parameters".
- **Fissa o variabile.** In coda alla sezione, la regola `params-fixed` elenca le regole delle funzioni ad arità fissa, `params-variable` quelle ad arità variabile. `function-call` (2.5.198.104) usa `[params-fixed] PtgFunc` e `params-variable PtgFuncVar`, e `PtgFunc` "MUST specify a function with a fixed number of parameters" (2.5.198.62). Quindi:
  - una funzione in `params-fixed`, o senza parametri, si scrive con `PtgFunc` (3 byte, senza conteggio);
  - una funzione in `params-variable` si scrive con `PtgFuncVar` (4 byte, `cparams` "MUST be within the range defined for the function", `fCeFunc` = 0 per Ftab, 2.5.198.63).
- **Lo script.** `ftab.py` verifica che ogni regola stia in una sola delle due liste e che le funzioni di `params-fixed` non abbiano parametri opzionali: entrambi i controlli passano. Nessuna funzione di `params-variable` ha arità minima uguale alla massima. L'arità massima è 30, coerente con "the maximum limit of arguments in a formula is only 30" della pagina di supporto Microsoft.
- **Le colonne di [`ftab.tsv`](ptg-operand-classes/ftab.tsv):**
  - `iftab_hex`, `iftab`, `name`;
  - `ptg` (`PtgFunc`/`PtgFuncVar`);
  - `min`, `max`;
  - `classes`, la classe ABNF di ogni posizione, compressa: `V` = `val`, `R` = `ref`, `RV` = `ref / val`, `RVx29` = 29 posizioni `RV`;
  - `abnf`, la regola originale;
  - `ecma376`, la sotto-sezione di ECMA-376 §18.17.7 con lo stesso nome;
  - `ecma_range_args`, gli argomenti che per ECMA §18.17.2 accettano un intervallo.

  Si rigenera con `python -I ftab.py <MS-XLS.txt> <ECMA-376-1.txt> > ftab.tsv`.
- **Controlli a campione.** Gli indici noti sono tutti al loro posto: IF = 0x01, SUM = 0x04, CHOOSE = 0x64 (lo conferma anche `choose-expression`), VLOOKUP = 0x66, OFFSET = 0x4E, SUMIF = 0x159, HYPERLINK = 0x167, User Defined Function = 0xFF. I buchi di numerazione stanno nella spec, non nell'estrazione: 0xCA–0xCB, 0xD9–0xDA, 0xF9–0xFA, 0x14D.
- **Funzioni del foglio di lavoro.** Delle 373 funzioni, **246** hanno una definizione in ECMA-376 §18.17.7 (158 `PtgFunc`, 88 `PtgFuncVar`). Le altre 127 sono funzioni dei fogli macro XLM (GOTO, HALT, GET.CELL, FOPEN…), le funzioni thai, DATESTRING/NUMBERSTRING e la "User Defined Function" 0xFF. [MS-XLS] non dice quali funzioni siano ammesse in una cella di foglio di lavoro.
- **Cosa Ftab non dice:**
  - se un `val` vuole value o array;
  - la classe di ritorno di ogni funzione;
  - quali funzioni sono volatili (serve per `PtgAttrSemi`, "specifies that this Rgce is volatile", 2.5.198.37);
  - quali sono ammesse in un foglio di lavoro.

## 4. `PtgAttr` di controllo e di ottimizzazione

**La grammatica** (2.5.198.104):

```
function-call = if-expression / choose-expression / [params-fixed] PtgFunc
              / params-variable PtgFuncVar / params-cetab PtgFuncVar / expression PtgAttrSum
if-expression     = expression PtgAttrIf 1*2(expression PtgAttrGoto) PtgFuncVar
choose-expression = expression PtgAttrChoose 1*29(expression PtgAttrGoto) PtgFuncVar
```

**Cosa dice la spec**

- `if-params` (IF) e `choose-params` (CHOOSE) stanno in `params-variable`, e SUM sta in `params-variable` come `sum-params`. Per la grammatica, IF e CHOOSE **si possono scrivere senza** `PtgAttrIf`/`PtgAttrGoto`/`PtgAttrChoose`, e SUM senza `PtgAttrSum`. La spec definisce le token di controllo come quelle che "are used at runtime to prescribe short-circuit evaluation inside conditional functions and can be ignored when converting parsed expressions into textual formulas" (2.2.2.3). Nessuna frase le rende obbligatorie.
- **Offset di IF.**
  - `PtgAttrIf.offset` = `EXPRESSION_SIZE` delle Ptg dopo la `PtgAttrIf` fino alla prima `PtgAttrGoto` inclusa.
  - Ogni `PtgAttrGoto.offset` = `EXPRESSION_SIZE` delle Ptg che restano nell'if-expression dopo quella Goto, meno 1. La `PtgFuncVar` finale è inclusa; per la struttura, "offset" è "1 less than the byte offset" (2.5.198.35).
  - `EXPRESSION_SIZE` conta i byte reali, non i pesi del §6.
  - La `PtgFuncVar` finale ha `fCeFunc` = 0 e `tab` = 0x0001.
- **Offset di CHOOSE.**
  - `cOffset` = numero di scelte n. Per la struttura è "1 less than the number of elements in rgOffset" (2.5.198.34), quindi `rgOffset` ha n+1 elementi e la `PtgAttrChoose` occupa 4 + 2(n+1) byte.
  - Il primo offset = dimensione della `PtgAttrChoose` meno 4, cioè 2(n+1).
  - L'(n+1)-esimo offset = `EXPRESSION_SIZE` dopo la `PtgAttrChoose` fino all'n-esima Goto.
  - Ogni Goto = byte rimanenti dopo di essa, meno 1. La `PtgFuncVar` finale ha `tab` = 0x0064.
- **`bitGoto`.** Vale 1, tranne nelle `ArrayParsedFormula` dove è indefinito (2.5.198.35).
- **SUM con `PtgAttrSum`.** `expression PtgAttrSum` è "the sum of an expression" (2.5.198.41) e sostituisce la `PtgFuncVar` di SUM con un solo argomento. La grammatica non pone vincoli `val`/`ref` sul suo argomento.

**Incoerenze e lacune**

- **`PtgAttrSum` e `VALUE_TYPE`.** Il nodo `expression PtgAttrSum` è `VALUE_TYPE` "if and only if" lo è il figlio `PtgAttrSum`. Ma `PtgAttrSum` non è nella lista delle foglie `VALUE_TYPE`, quindi non lo è. Presa alla lettera, una Formula di cella `=SUM(A1:A3)` scritta con `PtgAttrSum` violerebbe il vincolo sulla radice di 2.5.198.3. È quasi certamente una svista della spec; il comportamento va visto in Excel.
- **Base degli offset di CHOOSE.** Se gli offset di `rgOffset` si contano dall'inizio di `rgOffset`, il primo (2(n+1)) è giusto ma gli altri dovrebbero valere 2(n+1) + i byte dopo la `PtgAttrChoose`. Se si contano dalla fine della `PtgAttrChoose`, il primo dovrebbe valere 0. Le due frasi della spec usano basi diverse. Serve un CHOOSE salvato da Excel per stabilire la regola vera.
- **Excel richiede le `PtgAttr`?** Nessuna fonte ammessa lo dice. Ci sono due domande distinte:
  - Excel apre il file senza errori?
  - Calcola giusto con Ctrl+Alt+F9? Senza `PtgAttrIf` l'IF verrebbe valutato senza cortocircuito, e il risultato non cambia salvo effetti collaterali (funzioni volatili, errori).

  Va verificato in Excel desktop (§7).
- **Token Mem.** Anche `PtgMemFunc` & co. sono facoltative per la grammatica: una `binary-reference-expression` è già una `base-expression`. Excel le scrive davanti alle espressioni di riferimento (2.2.2.5), ma la spec non le rende obbligatorie. Va verificato insieme alle `PtgAttr` se il compilatore emette unioni e intersezioni.

## 5. Cosa dice ECMA-376 sulle classi (fonte pubblica ammessa, ma per xlsx)

ECMA-376 non parla di Ptg, ma descrive la semantica che le classi codificano.

**Intersezione implicita** (§18.17.2, paragrafo sulle formule normali e di matrice)

- In una formula normale, "Implicit intersection is performed on all arguments to functions except for those that allow a range".
- In una formula di matrice "All range arguments are interpreted to be their full range".

È esattamente la differenza fra un `PtgArea` di classe value (0x45, intersezione implicita) e uno di classe array (0x65, intervallo intero).

**Argomenti che accettano un intervallo.** Lo stesso paragrafo elenca, funzione per funzione, "the list of function arguments that allow a range". Il dato è nella colonna `ecma_range_args` di `ftab.tsv`: 110 voci, 94 delle quali sono funzioni di Ftab. Le 16 assenti sono successive a Excel 2003 o dell'Analysis ToolPak: AVERAGEIF(S), COUNTIFS, SUMIFS, GCD, LCM, NETWORKDAYS, WORKDAY, XIRR, XNPV…

**Incrocio con Ftab.** Nascono tre gruppi:

- **Parametri `ref` o `ref / val` che accettano un intervallo**: SUM, COUNT, AVERAGE, VLOOKUP e HLOOKUP sulla tabella, MATCH sull'array, INDEX, LARGE, SUMIF, OFFSET… Qui un riferimento può restare di classe reference.
- **Parametri solo `val` che accettano un intervallo** (24 funzioni): VALUE, TRANSPOSE, TYPE, MDETERM, MINVERSE, MMULT, TRUNC, SUMPRODUCT, SUMXMY2, SUMX2MY2, SUMX2PY2, CHITEST, CORREL, COVAR, FORECAST (tranne x), FTEST, INTERCEPT, PEARSON, RSQ, STEYX, SLOPE, TTEST (array-1, array-2), PROB (x_range, prob_range), MODE. Qui la grammatica vieta reference e la semantica vuole l'intervallo intero. L'unica classe compatibile con entrambe è **array**. Sono le candidate più forti a `PtgArea` 0x65 / `PtgFunc` 0x61.
- **Parametri `val` assenti dall'elenco** (ABS, SIN, LEN…): intersezione implicita, quindi classe **value**.

**Ritorno di un riferimento.** Il "Return Type" di §18.17.7 dice quali funzioni possono restituire un riferimento: OFFSET ("reference"), INDIRECT, IF, CHOOSE, VLOOKUP, HLOOKUP, LOOKUP ("any"), INDEX ("various": riferimento nella forma reference). Sono le uniche per cui una `PtgFunc`/`PtgFuncVar` di classe reference ha senso, per esempio in `ROW(OFFSET(A1,1,1))`, dove `row-params = [ref]`.

**Anomalie dell'elenco ECMA**, da non prendere alla lettera:

- VALUE, TYPE e TRUNC (x) compaiono come argomenti che accettano un intervallo, ma sono funzioni scalari;
- IRR, KURT, T, N e ISREF hanno parametri `ref / val` in Ftab ma mancano dall'elenco;
- `INDEX` ha `index-params = (ref / val), val, *2(val)` (minimo 2 argomenti), mentre ECMA rende opzionale row-number.

**Ipotesi di regola per il compilatore.** Non è scritta in nessuna fonte. Si deduce da [MS-XLS] (vincoli) più ECMA-376 (semantica) e va confermata in Excel:

1. Radice di una Formula di cella: classe value.
2. Parametro `ref`: classe reference.
3. Parametro `ref / val`:
   - un riferimento o una funzione che restituisce un riferimento: reference;
   - un'espressione di valore: value.
4. Parametro `val` nell'elenco ECMA "allow a range": classe array.
5. Parametro `val` fuori dall'elenco: classe value.
6. Operandi degli operatori di valore: value.
7. Operandi di `:` `,` spazio: reference.
8. **Propagazione** (il punto più incerto). Dentro un argomento di classe array, i sotto-operandi che sarebbero value diventano array, altrimenti `SUMPRODUCT(ABS(A1:A3))` farebbe l'intersezione implicita su A1:A3. ECMA lo suggerisce con l'esempio `SUM(SQRT({1,2,3,4}))` (§18.17.2). Non dice però come si codifichi in BIFF8.

## 6. I limiti di 2.5.198.104, calcolati esattamente

### 6.1 Dimensione pesata ≤ 1.800

- `ACTUAL_EXPRESSION_SIZE` dell'intera `Rgce` = somma degli `ACTUAL_PTG_SIZE`.
- La `RgbExtra` non entra: per esempio i dati di `PtgExtraArray` non contano, `PtgArray` pesa 15 fissi.
- I pesi:

| Ptg | Peso | Byte reali (dalla struttura) |
|---|---|---|
| `PtgStr` | 1 + (cch + 1) × 2 | 3 + cch o 3 + 2·cch |
| `PtgArray` | 15 | 8 |
| `PtgRef`, `PtgRefErr`, `PtgRefN` | 7 | 5 |
| `PtgArea`, `PtgAreaErr`, `PtgAreaN` | 13 | 9 |
| `PtgRef3d`, `PtgRefErr3d` | 9 | 7 |
| `PtgArea3d` | 15 | 11 |
| `PtgAreaErr3d` | **16** | 11 |
| ogni altra Ptg | i suoi byte reali | `PtgInt` 3, `PtgNum` 9, `PtgBool`/`PtgErr` 2, operatori e `PtgParen`/`PtgMissArg` 1, `PtgFunc` 3, `PtgFuncVar` 4, `PtgAttr*` 4 (`PtgAttrChoose` 4 + 2(n+1)), `PtgName` 5, `PtgNameX` 7, Mem 7, `PtgExp` 5 |

- Il peso di `PtgStr` conta sempre 2 byte per carattere più un terminatore, a prescindere dalla codifica compressa.
- Il 16 di `PtgAreaErr3d`, contro il 15 di `PtgArea3d` che ha la stessa dimensione reale, è un'anomalia: refuso o comportamento vero di Excel? Per cellstream conta poco, perché il compilatore non emette `PtgAreaErr3d` se non scrive riferimenti `#REF!`.
- La pagina di supporto Microsoft conferma il numero: "the maximum internal formula length is 1,800 bytes" in Excel 97-2003; oltre, Excel salva la formula in xls come `#VALUE!`.

### 6.2 Annidamento ≤ 8

- Si guarda l'albero sintattico della grammatica, in cui ogni nodo è una regola o una Ptg. Per ogni foglia, `NESTING_DEPTH` = numero di nodi `function-call` sul cammino dalla radice alla foglia. Nessuna foglia può superare 8.
- Sono `function-call` tutte le alternative della regola: `PtgFunc`, `PtgFuncVar`, if-expression, choose-expression, `expression PtgAttrSum`.
- Operatori e parentesi non contano.
- Esempi:
  - in `=SUM(A1)`, A1 ha profondità 1;
  - in `=IF(A1,SUM(B1),0)`, B1 ha profondità 2, e la `PtgFuncVar` di IF, che è una foglia anch'essa, ha profondità 1.
- La pagina di supporto Microsoft dice "in Excel 97-2003, the maximum levels of nesting is only 7". È coerente con 8 se "livelli di annidamento" conta le funzioni annidate *dentro* quella esterna (7 + 1 = 8 nodi sul cammino). Da confermare in Excel con 8 e 9 funzioni annidate.

### 6.3 `OPERAND_COUNT` della radice ≤ 40

**La definizione:**

- ogni Ptg che compare nella regola `operand` vale 1, comprese `PtgMissArg`, costanti e riferimenti;
- ogni altra Ptg vale 0: operatori, funzioni, `PtgAttr`, Mem, `PtgParen`;
- per un nodo interno, si prendono i figli con conteggio non nullo nel loro ordine, c₁…cₙ. Il conteggio del nodo è max over k di (k − 1 + cₖ).

**Il significato.** È la **profondità massima della pila di valutazione RPN**: quando si valuta il k-esimo argomento, sulla pila ci sono già i k − 1 risultati precedenti.

**Esempi:**

- `=1+2` → max(0 + 1, 1 + 1) = 2;
- `=SUM(A1,…,A30)` → 29 + 1 = 30;
- `=1+SUM(A1,…,A30)` → max(1, 1 + 30) = 31;
- `=A1+(A2+(A3+…))` annidato a destra cresce di 1 per livello; lo stesso a sinistra (`((A1+A2)+A3)+…`) resta 2.

Per if-expression e choose-expression contano solo le expression: le `PtgAttr` valgono 0. Il conteggio è quello della pila "piena", anche se a runtime IF accorcia.

La pagina di supporto Microsoft parla di "maximum limit of operands in formulas is only 40" per Excel 97-2003, coerente con il numero.

### 6.4 Arità

Il vincolo "argomenti nell'intervallo della funzione" della spec v1 viene da `cparams` (2.5.198.63) e dalle regole `params-fixed` (2.5.198.104): `min`/`max` in `ftab.tsv`.

## 7. Domande aperte

### Per una verifica in Excel desktop

Si scrivono le formule in Excel, si salva come .xls e si leggono i byte della `rgce` dei record `Formula`. Poi si fanno i file con varianti scritte da noi e si controlla l'apertura e Ctrl+Alt+F9.

1. **Classi scelte da Excel.**
   - `=A1+1`
   - `=A1:A3` in una cella della riga 2
   - `=SUM(A1:A3)`
   - `=SUM(A1)`
   - `=ABS(A1:A3)`
   - `=SUMPRODUCT(A1:A3,B1:B3)`
   - `=SUMPRODUCT(A1:A3*B1:B3)`
   - `=SUMPRODUCT(ABS(A1:A3))`
   - `=MMULT(...)` in una formula normale
   - `=TRANSPOSE(A1:C1)` normale
   - `=CORREL(A1:A3,B1:B3)`
   - `=VLOOKUP(A1,B1:C3,2,FALSE)`
   - `=INDEX(A1:C3,2,2)`
   - `=ROW(OFFSET(A1,1,1))`
   - `=SUM(OFFSET(A1,0,0,3,1))`
   - `=SUM(IF(A1>0,B1:B3,C1:C3))`
   - `=CHOOSE(2,A1,B1:B3)`
   - `=Sheet2!A1:A3` dentro SUM
   - `=VALUE(A1:A3)`, `=TRUNC(A1:A3)` (le anomalie ECMA)

   Con queste formule si conferma o si smentisce l'ipotesi del §5, propagazione compresa.
2. **`PtgAttr` obbligatorie?** Le varianti, scritte da cellstream:
   - IF senza `PtgAttrIf`/`Goto`;
   - CHOOSE senza `PtgAttrChoose`;
   - `SUM(A1:A3)` con `PtgFuncVar` invece di `PtgAttrSum`.

   Excel le apre? Le ricalcola? Cosa scrive Excel quando risalva?
3. **Base degli offset di `PtgAttrChoose`**: leggere un CHOOSE salvato da Excel (§4).
4. **`PtgAttrSum` come radice**: Excel scrive `=SUM(A1:A3)` con `PtgAttrSum`? Se sì, l'incoerenza di `VALUE_TYPE` è della spec.
5. **Token Mem**: per `=SUM(A1:A3 B2:C2)` e `=SUM((A1,B1))` Excel scrive `PtgMemFunc`/`PtgMemArea`? Un file senza le Mem si apre?
6. **Annidamento**: 8 funzioni annidate si salvano in xls, 9 no? Questo conferma che "7 livelli" è lo stesso limite.
7. **Volatili**: `=NOW()`, `=RAND()`, `=OFFSET(...)`, `=INDIRECT(...)` hanno `PtgAttrSemi` in testa? E `fAlwaysCalc` nel record Formula? Senza, Excel ricalcola comunque?
8. **Peso di `PtgAreaErr3d`**: solo se un giorno si scrivono riferimenti `#REF!` 3D.

### Per l'utente (scelte, non verifiche)

9. **Funzioni XLM in Ftab.** La spec v1 ammette "funzioni della tabella predefinita di BIFF8". Ftab contiene 127 nomi senza definizione ECMA-376: funzioni dei fogli macro (GET.CELL, FOPEN, HALT…) e funzioni thai. Si accettano tutte, o solo le 246 con definizione ECMA? Una funzione XLM in una cella di foglio di lavoro probabilmente dà errore in Excel.
10. **Funzioni dell'Analysis ToolPak** (EDATE, EOMONTH, NETWORKDAYS, WORKDAY, XIRR…). Non sono in Ftab: in BIFF8 passano per 0xFF "User Defined Function" con un nome esterno, cioè `PtgNameX` più `SupBook` di add-in. Per la spec v1 cadono in `InvalidValue` come "funzioni successive a Excel 2003"? Va deciso esplicitamente, perché in Excel 2003 esistevano già.
11. **Ammissibilità di altre fonti.** La documentazione del formato Excel pubblicata dal progetto OpenOffice.org e il "Microsoft Excel 97 Developer's Kit" di Microsoft Press descrivono le classi delle token e le tabelle per funzione. È documentazione, non codice: l'ADR 0001 la ammetterebbe, ma l'issue #98 restringe le fonti a quelle Microsoft. Non sono state aperte. Se l'utente le ammette, sarebbero il riscontro più rapido per l'ipotesi del §5. Le verifiche in Excel restano comunque l'oracolo.
