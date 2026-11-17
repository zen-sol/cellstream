# Panic ed eccezioni PHP con ext-php-rs 0.16

Ricerca per la issue #23. Stato delle fonti al 17 novembre 2026. Versione esaminata: **ext-php-rs 0.16.5** (tag `ext-php-rs-v0.16.5`, commit `15299bd1a`, 16/11/2026), più php-src ramo `PHP-8.4`. Il repository di ext-php-rs ora sta in `github.com/extphprs/ext-php-rs` (il vecchio `davidcole1340/ext-php-rs` reindirizza lì). Il vocabolario segue `GLOSSARY.md` (Core, Binding).

ext-php-rs e php-src non sono implementazioni di fogli di calcolo: leggerne sorgente, test e documentazione è ammesso dall'ADR 0001.

## Domanda

Cosa fa ext-php-rs 0.16.x quando una funzione o un metodo esportato va in panic: lo converte in eccezione PHP, termina il processo, o il comportamento è indefinito (unwinding attraverso `extern "C"`)? Inoltre:

- come si lancia da Rust un'eccezione PHP di una classe nostra, con gerarchia (`extends`) e proprietà aggiuntive;
- cosa cambia tra `panic = "abort"` e `panic = "unwind"`, e se ext-php-rs richiede uno dei due;
- differenze tra NTS e ZTS e su Windows;
- come un bailout di PHP (`zend_bailout`, cioè `longjmp`: errori fatali, `E_ERROR`, `memory_limit`) interagisce con i frame Rust e con `Drop`.

## In breve

- **Un panic diventa un'eccezione PHP `\Error`**, non un abort e non UB, a partire dalla **0.16.0** (PR #786) [1][2]. Ogni handler generato dalle macro (`#[php_function]`, metodi, metodi statici, costruttori, `#[php_impl_interface]`, `Closure`) gira dentro `zend::run_handler`, che fa `catch_unwind` dentro uno `zend_try` [3][4]. Il messaggio è `Rust panic: <messaggio>`. L'eccezione è un `\Error`, quindi `catch (\Exception $e)` **non** la intercetta, `catch (\Throwable $e)` sì. Il processo continua.
- **Prima della 0.16 un panic terminava il processo**: `try_catch` intercettava il panic solo per rilanciarlo, e un panic che esce da un `extern "C"` fa abort da Rust 1.81 [2][13].
- **Restano casi che fanno abort**: un secondo panic durante l'unwinding, il profilo `panic = "abort"`, gli hook installati fuori da una chiamata PHP (observer, module globals, SAPI) e ogni `extern "C"` scritto a mano senza `run_handler` (compresa la funzione `startup` di `#[php_module]`) [1][2].
- **`panic = "abort"` disattiva tutto**: con abort non c'è niente da intercettare e un bug in cellstream uccide il worker PHP-FPM, o l'intero processo Apache con tutti i suoi thread in ZTS. ext-php-rs non impone un profilo, ma la sua politica funziona solo con `unwind` (il default di Cargo). **Il Binding deve restare su `unwind`.**
- **Un bailout salta i frame Rust senza eseguire `Drop`** su Linux e macOS. Su Windows il `longjmp` di MSVC fa un *forced unwinding* che esegue i distruttori, ma non va dato per scontato [5]. Per Rust è **comportamento indefinito** se i frame saltati hanno distruttori pendenti (RFC 2945) [14]. ext-php-rs lo mitiga: `run_handler` intercetta il bailout ai bordi di ogni handler, esegue i `BailoutGuard` registrati e rilancia il bailout [3][6].
- **Gli oggetti PHP sopravvivono meglio dello stack**: dopo un bailout lo shutdown della richiesta chiama comunque `free_obj` su ogni oggetto, e il `free_obj` di ext-php-rs esegue il `Drop` della struct Rust [11][16]. Lo stato del Reader che vive dentro l'oggetto PHP viene quindi liberato. Si perdono solo i valori sullo stack degli handler.
- **Eccezioni proprie**: `#[php_class]` più `#[php(extends(ce = ce::exception, stub = "\\Exception"))]` per la radice, `#[php(extends(NostraClasse))]` per le figlie, e `PhpException::from_class::<T>()` per lanciarle [7][8]. Per le proprietà aggiuntive si costruisce l'oggetto e lo si lancia con `PhpException::with_object` / `throw_object` [9].
- **Attenzione, dedotto dal sorgente e non ancora verificato**: una classe di eccezione definita con `#[php_class]` sostituisce `create_object`, quindi non passa da `zend_default_exception_new` e con buona probabilità ha `getFile()` vuoto, `getLine()` a 0 e trace vuota [10][15]. Va verificato con un test prima di fissare il design (vedi Domande aperte).
- **NTS e ZTS**: la politica su panic e bailout è identica. La pila dei `BailoutGuard` è `thread_local` e i guard sono `!Send`, coerente con un executor per thread in ZTS. La CI di ext-php-rs esegue i test di integrazione sui panic su Linux, macOS e Windows, NTS e TS [6][12].

## Panic in una funzione o un metodo esportato

### Il meccanismo (0.16.5)

La macro `#[php_function]` genera un handler `extern "C"` (`vectorcall` su Windows) il cui corpo è racchiuso in `run_handler` [4]:

```rust
extern fn handler(ex: &mut ExecuteData, retval: &mut Zval) {
    ::ext_php_rs::zend::run_handler(::std::panic::AssertUnwindSafe(|| {
        #handler_body
    }));
}
```

Lo stesso schema c'è per i metodi di `#[php_impl]` (`crates/macros/src/impl_interface.rs` riga 374), per il costruttore (`src/builders/class.rs` righe 303–330) e per le `Closure` (`src/closure.rs` riga 144) [4].

`run_handler` (`src/zend/try_catch.rs` righe 57–64) [3]:

```rust
pub fn run_handler<F: FnOnce() + UnwindSafe>(func: F) {
    match try_catch(func) {
        Ok(()) => {}
        Err(CatchError::Bailout) => unsafe { bailout() },
        Err(CatchError::Panic(message)) => panic_exception(&message).throw(),
        Err(err @ CatchError::NullPanicPtr) => panic_exception(&err.to_string()).throw(),
    }
}
```

`try_catch` chiama il wrapper C `ext_php_rs_zend_try_catch` (`src/wrapper.c` righe 117–125), cioè `zend_try { *result = callback(ctx); } zend_catch { return true; }` [3]. Il callback è `panic_wrapper` (righe 101–110), che esegue la closure sotto `catch_unwind`. Quindi:

1. un **panic** fa unwinding dei soli frame Rust dentro la closure, eseguendone i `Drop`, e viene fermato da `catch_unwind` *prima* di raggiungere il frame C. Non attraversa mai `extern "C"`;
2. `run_handler` crea `PhpException::new("Rust panic: …", 0, ce::error())` (righe 39–41) e la lancia. L'handler ritorna normalmente.

Se un'eccezione PHP è già pendente quando avviene il panic, `throw()` non fa nulla: prosegue l'eccezione originale e il panic arriva solo al panic hook (`src/exception.rs` righe 110–113) [9][1]. Il panic hook di default scrive comunque posizione e messaggio su stderr [1].

### Gli handler degli oggetti

Getter e setter delle proprietà, `isset()`, il cast `(array)`, `var_export` e `clone` di un oggetto Rust passano da `catch_panic` (`try_catch.rs` righe 66–74), che usa solo `catch_unwind` senza `zend_try`, per non pagare un `setjmp` a ogni accesso a una proprietà [3]. Il panic diventa lo stesso `\Error`.

Un panic nel `Drop` di un oggetto Rust (eseguito da `free_obj`, `src/zend/handlers.rs` righe 126–157) diventa un `E_WARNING` `Rust panic in Drop for <Class>: …`, e l'oggetto viene liberato comunque. Lì non si può lanciare un'eccezione, perché `free_obj` gira anche dal garbage collector e allo shutdown [11][1].

### Cosa fa ancora abort

Dalla guida (`guide/src/exceptions.md` righe 100–112) e dalla guida di migrazione 0.16 (righe 1059–1064) [1][2]:

- un secondo panic durante l'unwinding del primo (per esempio un `Drop` che va in panic mentre si srotola un panic): Rust fa abort;
- un profilo con `panic = "abort"`: non c'è nulla da intercettare;
- gli hook che ext-php-rs installa fuori da una chiamata PHP: observer, zend extension, error e exception observer, costruttore e distruttore dei module globals, trampolini SAPI di `embed`;
- ogni `extern "C"` che diamo noi all'engine: `info_function`, le funzioni di startup e shutdown della richiesta, `post_deactivate_function`, la funzione `startup` di `#[php_module]`, le operazioni dei stream wrapper, e gli handler scritti a mano per `FunctionBuilder::new` se non chiamano `run_handler`.

Un panic *durante la registrazione* in MINIT (classi, costanti) è invece intercettato da `startup_guard` (`src/internal/mod.rs` righe 34–50): diventa un `E_CORE_WARNING` e il modulo non parte ("Unable to start … module") [2].

### Prima della 0.16

Fino alla 0.15.x `try_catch` intercettava il panic solo per rilanciarlo con `resume_unwind`. Il panic usciva quindi dall'handler `extern "C"` e, da Rust 1.81 (PR rust-lang/rust#116088), un panic che esce da una funzione `extern "C"` fa **abort** del processo [2][13]. Prima di Rust 1.81 era UB. La PR #786, inclusa nella 0.16.0 del 29/09/2026, ha cambiato questo comportamento ed è marcata breaking [2][17].

### Verifica nei test di ext-php-rs

`tests/src/integration/panic/` contiene fixture che vanno in panic di proposito (funzione, metodo, costruttore, closure, proprietà, clone, drop, payload non stringa, panic dopo un throw, panic annidato dentro una callback PHP, `BailoutGuard`), con lo script PHP che verifica di ricevere un `\Error` `Rust panic: …` e che l'engine continui a funzionare [12]. Il job "Build and Test" li esegue su `ubuntu-latest`, `macos-latest` e `windows-latest`, PHP 8.1–8.5 (8.6 escluso su Windows), `phpts: [ts, nts]` [6].

## `panic = "abort"` contro `panic = "unwind"`

| | `unwind` (default di Cargo) | `abort` |
|---|---|---|
| Panic in un handler generato | `\Error` "Rust panic: …", la richiesta continua [1] | abort del processo: il worker FPM muore; in ZTS (Apache, FrankenPHP) muore l'intero processo con tutti i thread |
| `Drop` dei frame Rust al panic | eseguiti dall'unwinding prima di `catch_unwind` [3] | non eseguiti |
| `BailoutGuard`, bailout | invariati | invariati (il bailout non è un panic) |
| Dimensione binario | un po' più grande (landing pad) | più piccolo |

ext-php-rs non dichiara un profilo `panic` né in `Cargo.toml` né nella guida: tutta la sua politica sui panic presuppone `unwind`, e la guida elenca `panic = "abort"` tra i casi in cui "nothing is caught" [1]. Il profilo vale per tutto il workspace, quindi anche il Core viene compilato con `unwind`.

Per renderlo un vincolo verificato e non una convenzione, il Binding può aggiungere un controllo a tempo di compilazione (`cfg(panic = "...")` è stabile da Rust 1.60):

```rust
#[cfg(not(panic = "unwind"))]
compile_error!("the PHP Binding requires panic = \"unwind\": a panic must become a PHP \\Error, not abort the PHP process");
```

## Bailout (`zend_bailout` / `longjmp`) e frame Rust

### Cos'è un bailout

`zend_try` salva un `JMP_BUF` in `EG(bailout)` e fa `SETJMP` (`Zend/zend.h` righe 270–286). `_zend_bailout` fa `LONGJMP(*EG(bailout), FAILURE)` dopo aver impostato `CG(unclean_shutdown) = 1` (`Zend/zend.c` righe 1256–1270) [15]. `SETJMP`/`LONGJMP` sono `sigsetjmp`/`siglongjmp` o `setjmp`/`longjmp` (`Zend/zend_portability.h` righe 398–404). Provocano un bailout gli errori fatali (`E_ERROR`, `E_CORE_ERROR`, `E_COMPILE_ERROR`, `E_USER_ERROR`) e il superamento di `memory_limit` [5]. `exit()` e `die()` in PHP 8 **non** fanno bailout: lanciano un'eccezione interna (`unwind_exit`), l'handler ritorna normalmente e Rust esegue i distruttori [5].

### Cosa succede ai frame Rust

Il `longjmp` salta dal punto dell'errore (dentro una chiamata alla Zend API: `emalloc`, `zend_error`, una callback PHP chiamata con `ZendCallable::try_call`) fino allo `zend_try` più interno. Su Linux e macOS i frame Rust intermedi vengono **deallocati senza eseguire `Drop`** [5]. Su Windows il `longjmp` di MSVC è un *forced unwinding* che esegue i distruttori Rust; la guida dice esplicitamente "Do not rely on this" [5].

Per il linguaggio Rust questo è **UB** quando i frame saltati hanno distruttori pendenti (non-POF): l'RFC 2945 (`C-unwind`) lo dichiara "explicitly undefined behavior" indipendentemente da piattaforma, ABI e panic runtime, e anche per i frame POF il comportamento non è ancora specificato [14]. In pratica rustc oggi lo tollera (lo stesso RFC rimanda alla PR rust-lang/rust#48572), ed ext-php-rs ci convive.

### Come lo gestisce ext-php-rs 0.16

- **Ogni handler esportato è un punto di cattura.** `run_handler` passa da `try_catch`, quindi uno `zend_try` per chiamata. Su bailout `do_try_catch` (`try_catch.rs` righe 161–188) esegue `run_cleanups_above(depth)` e restituisce `CatchError::Bailout`. `run_handler` rilancia il bailout con `zend_bailout()` verso lo `zend_try` esterno (riga 60) [3]. Il bailout quindi attraversa al massimo i frame Rust di **un** handler alla volta.
- **`BailoutGuard<T>`** (`src/zend/bailout_guard.rs`) sposta il valore sullo heap e lo registra in una pila `thread_local`. Il `try_catch` che cattura il bailout esegue il `Drop` dei guard creati al suo interno, dal più recente [3][5]. Dalla 0.16.0 (PR #785) la pulizia è legata al frame `try_catch` e il guard è `!Send` [2]. Costa un'allocazione: la guida lo raccomanda solo per risorse vere (file, connessioni, lock) [5].
- **La closure stessa si perde**: `CatchFrame` tiene la closure in `ManuallyDrop` e su bailout non la rilascia, quindi i valori catturati vanno in leak (`try_catch.rs` riga 76) [3].
- **Storia**: la issue #537 ("PHP bypass Rust destructors when `zend_bailout`") è stata chiusa con la PR #625 (0.15.x), che ha introdotto `BailoutGuard` [18].

### Gli oggetti PHP vengono comunque liberati

Dopo un bailout la richiesta termina con `CG(unclean_shutdown) = 1`. In `shutdown_destructors` (`Zend/zend_execute_API.c` righe 253–268) i `__destruct` vengono saltati se falliscono, ma `zend_objects_store_free_object_storage` (chiamata alla riga 430, definita in `Zend/zend_objects_API.c` righe 83–115) chiama `free_obj` su ogni oggetto il cui `free_obj` non è quello standard, anche nel percorso di *fast shutdown* [16]. Il `free_obj` di ext-php-rs esegue `drop_in_place` sulla struct Rust [11]. Quindi:

> lo stato che vive **dentro un oggetto PHP** (`ZendClassObject<T>`) viene rilasciato con `Drop` anche dopo un errore fatale; lo stato che vive **solo sullo stack** di un handler no (salvo `BailoutGuard`).

### `memory_limit` nelle patch release recenti

La ricerca della issue #4 ha rilevato che da **PHP 8.3.36 / 8.4.27 / 8.5.12** il superamento di `memory_limit` non fa più `longjmp` immediato: l'errore viene accodato e sollevato al ritorno nella VM, e ci sono allocazioni fallibili `_femalloc` [19]. La guida di ext-php-rs su `BailoutGuard` cita ancora `memory_limit` tra le cause di bailout [5], cosa vera solo per le release precedenti. Gli errori fatali espliciti restano bailout.

## Lanciare eccezioni PHP proprie

### Il caso semplice: `PhpResult` e `PhpException`

Una funzione esportata restituisce `PhpResult<T>` (= `Result<T, PhpException>`). `IntoZval for Result<T, E: Into<PhpException>>` lancia l'eccezione se il risultato è `Err` [1]. `PhpException` ha tre costruttori (`src/exception.rs`) [9]:

- `PhpException::new(message, code, &'static ClassEntry)`;
- `PhpException::from_message(message)`: classe `\Exception`, code 0;
- `PhpException::from_class::<T: RegisteredClass>(message)`: la classe registrata con `#[php_class]`.

Dalla 0.16 `throw()` restituisce `()`: se la classe non si può lanciare (interfaccia, classe astratta, NUL nel messaggio, valore non oggetto), lancia un `\Error` "cannot throw …; original message: …" [2][9]. Per un nostro tipo di errore conviene implementare `From<CoreError> for PhpException` [1].

### Gerarchia con `extends`

`#[php(extends(...))]` ha due forme (`guide/src/macros/classes.md` righe 20–23) [7]:

- `#[php(extends(ce = ce::exception, stub = "\\Exception"))]` per estendere una classe interna di PHP (`ce::exception`, `ce::error` e così via; per `\RuntimeException` serve una funzione `fn() -> &'static ClassEntry` che la cerchi, perché `zend::ce` espone solo le classi del core Zend);
- `#[php(extends(MiaClasseRust))]` per estendere un'altra classe `#[php_class]`.

Schema per una gerarchia (nomi indicativi, la gerarchia vera la decide la issue #24):

```rust
#[php_class]
#[php(name = "Cellstream\\Exception\\CellstreamException")]
#[php(extends(ce = ce::exception, stub = "\\Exception"))]
#[derive(Default)]
pub struct CellstreamException;

#[php_class]
#[php(name = "Cellstream\\Exception\\CorruptFileException")]
#[php(extends(CellstreamException))]
#[derive(Default)]
pub struct CorruptFileException {
    #[php(prop)]
    sheet: Option<String>,
    #[php(prop)]
    offset: Option<i64>,
}
```

Le classi vanno registrate in ordine, genitore prima del figlio (`module.class::<CellstreamException>().class::<CorruptFileException>()`); dalla 0.16.0 la classe genitore viene risolta solo al momento della registrazione (PR #780) [17]. Gli stub generati scrivono i genitori con nome completamente qualificato (PR #799, 0.16.1) [17]. Il limite documentato sui metodi del genitore che non funzionano sulle istanze della figlia [7] riguarda metodi Rust, e per le eccezioni non conta.

### Proprietà aggiuntive

Due strade:

1. **Campi `#[php(prop)]` nella struct, oggetto lanciato con `with_object`** [9]:
   ```rust
   let ex = CorruptFileException { sheet: Some(name), offset: Some(off) };
   Err(PhpException::from_message(msg).with_object(ex.into_zval(false)?))
   ```
   Con `with_object` messaggio e code non vengono impostati da `PhpException`: vanno messi nell'oggetto. L'esempio di `throw_object` nella documentazione lo fa con campi `message`/`code` in ombra [9]. La perdita di uno `zend_string` per chiamata a `getMessage()` su un campo `#[php(prop)]` in ombra (issue #738) è corretta dalla 0.16.1 (PR #801) [17][18].
2. **`from_class::<T>()`** quando bastano messaggio e code: `zend_throw_exception` istanzia la classe tramite `create_object`. ext-php-rs usa `T::default_init()` se la struct implementa `Default`, altrimenti un oggetto non inizializzato (`src/builders/class.rs` righe 282–301), e poi PHP imposta `message` e `code` [10]. I campi Rust restano al loro `Default`.

### Il problema probabile di `file`, `line` e `trace`

In php-src `file`, `line` e `trace` di un'eccezione vengono valorizzati **solo** da `zend_default_exception_new`, il `create_object` di `\Exception`/`\Error` (`Zend/zend_exceptions.c` righe 261–297). `zend_throw_exception` non li tocca [15]. Una classe interna figlia eredita `create_object` dal genitore in `do_inherit_parent_constructor` (`Zend/zend_inheritance.c` righe 133–140) [15]. ext-php-rs però, *dopo* `zend_register_internal_class_ex`, sovrascrive `create_object` con il proprio per ogni `#[php_class]` (`src/builders/class.rs` righe 478–482 e 551–553; `src/builders/module.rs` riga 601) [10].

Ne consegue, **per deduzione dal sorgente e senza averlo eseguito**, che un'eccezione `#[php_class]` lanciata da Rust ha `getFile() === ""`, `getLine() === 0` e `getTrace() === []`. I test di integrazione di ext-php-rs verificano `getFile()` solo per eccezioni PHP (`tests/src/integration/exception/exception.php` riga 23), mai per una classe definita in Rust [12]. Se il test lo conferma, le alternative sono:

- registrare le classi di eccezione con `ClassBuilder` senza `object_override` (così ereditano `zend_default_exception_new`), creare l'oggetto con `ZendObject::new(ce)` (che chiama `create_object`, `src/types/object.rs` righe 98–112), chiamare `__construct(message, code, previous)` con `try_call_method` e impostare le proprietà aggiuntive pubbliche con `set_property`. `set_property` passa da `write_property` con lo scope corrente, quindi le proprietà `protected` di `\Exception` non si possono scrivere direttamente [10];
- oppure proporre a monte che `create_object` di ext-php-rs chiami il `create_object` del genitore quando questo è un'eccezione.

## NTS, ZTS e Windows

- **NTS e ZTS**: nessuna differenza nella politica su panic e bailout. `EG(bailout)` è per thread in ZTS, la pila dei `BailoutGuard` è `thread_local` e i guard sono `!Send` [3][5]. La matrice CI copre `ts` e `nts` su tutti e tre i sistemi operativi [6].
- **Windows**: `catch_unwind` funziona normalmente (i panic Rust su MSVC usano le eccezioni SEH). Cambia il bailout: il `longjmp` di MSVC fa forced unwinding ed esegue i `Drop` dei frame Rust [5][14]. Il comportamento è quindi *diverso* da Linux e macOS, e resta UB per Rust. Le build Windows di ext-php-rs richiedono Rust nightly (`abi_vectorcall`) [6], come già annotato nella issue #4.
- **ZTS e `panic = "abort"`**: in un SAPI multithread (Apache worker, FrankenPHP) un abort termina tutte le richieste in corso nel processo, non solo quella che ha causato il panic. È una ragione in più per `unwind`.

## Raccomandazione per il Binding

1. **`panic = "unwind"` obbligatorio**, verificato con `compile_error!` sotto `cfg(not(panic = "unwind"))` nel crate del Binding. Nessun profilo del workspace usa `abort`.
2. **Solo handler generati dalle macro**. Niente `extern "C"` scritti a mano; se servono, il corpo passa da `zend::run_handler`. Nessuna logica che può andare in panic nella funzione `startup` di `#[php_module]` né in hook (observer, info function, RINIT/RSHUTDOWN): lì un panic fa ancora abort.
3. **Panic = bug, quindi `\Error`**. La conversione di default di ext-php-rs (`\Error` "Rust panic: …") realizza già la regola della issue #16 ("il Binding intercetta i panic al confine con PHP e li converte in un'eccezione") ed è coerente con la semantica PHP: `\Error` segnala errori di programmazione e non viene intercettato da `catch (\Exception)`. Non serve una classe nostra per i panic. Serve invece **avvelenare l'oggetto**: un panic a metà di `next()` può lasciare il Reader in uno stato incoerente. I metodi degli oggetti con stato (Reader, Writer) eseguono il corpo in un `catch_unwind` del Binding, segnano l'oggetto come *poisoned* e rilanciano con `resume_unwind`, così ext-php-rs produce lo stesso `\Error`. Ogni chiamata successiva lancia subito un `\Error` "object is unusable after an internal error".
4. **Lo stato vive negli oggetti PHP, non sullo stack**. Reader, Writer, buffer e handle di file stanno dentro la struct `#[php_class]`: dopo un bailout `free_obj` li rilascia con `Drop` allo shutdown della richiesta. Negli handler, tra una chiamata alla Zend API e l'altra (costruzione dell'array di una riga, callback PHP), non si tengono sullo stack valori che possiedono risorse del sistema operativo. Se serve, si usa `BailoutGuard`.
5. **Il Core non chiama mai la Zend API**, quindi un bailout non può nascere dentro i frame del Core, tranne nel caso in cui il Core riceva un allocatore su Zend MM (opzione 2 della issue #4). In quel caso l'allocatore usa `_femalloc` (fallibile, PHP ≥ 8.3.36/8.4.27/8.5.12) e restituisce `Err`; sulle versioni precedenti si ripiega sull'allocatore di sistema, mai su `emalloc` che fa `longjmp` attraverso il Core.
6. **Il Binding non emette mai `E_ERROR`** (per esempio `php_error` con `ErrorType::Error`): ogni errore diventa un'eccezione.
7. **Eccezioni**: gerarchia con `#[php_class]` + `#[php(extends(...))]`, `impl From<CoreError> for PhpException` nel Binding, proprietà di contesto (Sheet, riga, colonna, offset) come campi `#[php(prop)]` lanciati con `with_object`, *a condizione* che il test su `getFile()`/`getLine()` passi. Altrimenti si usa la strada `ClassBuilder` descritta sopra. La forma della gerarchia la decide la issue #24.

## Domande aperte

- **`file`/`line`/`trace` delle eccezioni `#[php_class]`**: confermare con un test (estensione minima, `throw_custom_exception()`, controllo di `getFile()`, `getLine()`, `getTraceAsString()`). Se confermato, aprire una issue a monte su ext-php-rs e scegliere la strada `ClassBuilder` per le nostre eccezioni.
- **Costo di `run_handler`**: uno `zend_try` (`setjmp`) per chiamata. La misura di ~343 istruzioni per chiamata citata nella issue #4 viene dalla PR #699, *prima* della PR #786 (0.16.0) e della PR #802 ("Cheaper calls and throws", 0.16.1). Va rimisurata sulla 0.16.5 con il ciclo `foreach` del Reader.
- **Windows e bailout**: verificare in CI che un bailout attraverso un handler del Binding (callback PHP che fa un errore fatale) non corrompa nulla su Windows, dove i `Drop` vengono eseguiti dal forced unwinding. In particolare: un `Drop` eseguito durante un `longjmp` non deve chiamare la Zend API.
- **Classe base**: `\Exception` o `\RuntimeException` per la radice della gerarchia, e una funzione `ClassEntry` per le classi SPL. Spetta alla issue #24.
- **Avvelenamento**: confermare che il costo di un `catch_unwind` in più per metodo (zero sul percorso senza panic) è trascurabile, e decidere se avvelenare anche dopo un bailout (lo stato in quel caso viene comunque distrutto con la richiesta).

## Fonti

Riferimenti a ext-php-rs al tag `ext-php-rs-v0.16.5`: `https://github.com/extphprs/ext-php-rs/blob/ext-php-rs-v0.16.5/<percorso>`. Riferimenti a php-src al ramo `PHP-8.4`: `https://github.com/php/php-src/blob/PHP-8.4/<percorso>`.

1. ext-php-rs, guida "Exceptions", sezione "Panics": `guide/src/exceptions.md` righe 1–130.
2. ext-php-rs, guida di migrazione v0.16: `guide/src/migration-guides/v0.16.md` righe 940–1064 ("Panics Stay on the Rust Side of the FFI Boundary", "What still aborts", "MINIT fails instead of panicking"); `CHANGELOG.md`, sezione 0.16.0 (PR #785, #786, #758).
3. ext-php-rs, `src/zend/try_catch.rs` (righe 29–41 `panic_message`/`panic_exception`, 57–64 `run_handler`, 66–74 `catch_panic`, 76–110 `CatchFrame`/`panic_wrapper`, 161–188 `do_try_catch`, 203–205 `bailout`); `src/wrapper.c` righe 117–139.
4. ext-php-rs, codice generato dalle macro: `crates/macros/src/function.rs` righe 296–309; `crates/macros/src/impl_interface.rs` riga 374; `src/builders/class.rs` righe 303–330; `src/closure.rs` riga 144; snapshot in `crates/macros/tests/expand/function.expanded.rs`.
5. ext-php-rs, guida "Bailout Guard": `guide/src/advanced/bailout_guard.md` righe 1–147; `src/zend/bailout_guard.rs` righe 1–80.
6. ext-php-rs, CI: `.github/workflows/build.yml` righe 95–181 (matrice `os × php × rust × phpts`, esclusione di Windows con Rust stable, `cargo test --workspace`).
7. ext-php-rs, guida "Classes": `guide/src/macros/classes.md` righe 20–31 (`extends`, `implements`), 126–157 (`RedisException`), 160–260 (classe Rust che estende una classe Rust).
8. ext-php-rs, `src/exception.rs` righe 69–71 (`from_class`).
9. ext-php-rs, `src/exception.rs` righe 20–127 (`PhpException`, `with_object`, `throw`) e 220–266 (`throw_object` con l'esempio `JsException`).
10. ext-php-rs, `src/builders/class.rs` righe 281–340 (`object_override`, `create_object`), 470–553 (registrazione e sovrascrittura di `create_object`); `src/builders/module.rs` righe 595–606; `src/types/class_object.rs` righe 105–132; `src/types/object.rs` righe 98–112 (`ZendObject::new`) e 351–366 (`set_property`).
11. ext-php-rs, `src/zend/handlers.rs` righe 126–157 (`free_obj`) e usi di `catch_panic` (righe 163, 307, 382, 411, 439, 470, 501, 605).
12. ext-php-rs, test di integrazione: `tests/src/integration/panic/` (`mod.rs` e script `panic_*.php`); `tests/src/integration/exception/mod.rs` e `exception.php`.
13. Rust 1.81.0 (05/09/2024), release notes: "Abort on uncaught panics in `extern "C"` functions" (rust-lang/rust#116088).
14. Rust RFC 2945 "C-unwind ABI", sezioni "Forced unwinding" e "Frame deallocation and forced unwinding": `https://github.com/rust-lang/rfcs/blob/master/text/2945-c-unwind-abi.md`.
15. php-src: `Zend/zend.h` righe 270–286 (`zend_try`/`zend_catch`); `Zend/zend.c` righe 1256–1270 (`_zend_bailout`); `Zend/zend_portability.h` righe 398–404; `Zend/zend_exceptions.c` righe 261–297 (`zend_default_exception_new`) e 854–891 (`zend_throw_exception`); `Zend/zend_inheritance.c` righe 133–140.
16. php-src: `Zend/zend_execute_API.c` righe 253–268 (`shutdown_destructors`) e 430; `Zend/zend_objects_API.c` righe 83–115 (`zend_objects_store_free_object_storage`).
17. ext-php-rs `CHANGELOG.md`: 0.16.0 (PR #780, #785, #786), 0.16.1 (PR #799, #801, #802); PR #786 "fix!: keep Rust panics on the Rust side of the FFI boundary", unita il 20/09/2026.
18. Issue ext-php-rs: #537 "PHP bypass Rust destructors when `zend_bailout`" (chiusa, PR #625); #738 "Fix #[php(prop)] String getter leak on Exception::getMessage path" (chiusa dalla PR #801); #117 "Panic when using PhpException::from_class" (chiusa).
19. cellstream, ricerca della issue #4: `research/php-ext-toolchain.md` sul branch `research/php-ext-toolchain`, sezione "Memoria".
