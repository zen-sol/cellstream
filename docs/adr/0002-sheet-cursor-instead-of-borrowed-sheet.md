# Sheet come cursore del lettore, non come oggetto preso in prestito

Nella Streaming Read il Core non espone un `SheetReader<'a>` che prende in prestito il lettore del Workbook. Il lettore stesso ha uno stato "Sheet corrente": `select_sheet()` lo sceglie e `next_row()` legge da lì. La regola "uno Sheet alla volta" si controlla quindi a runtime e non con il borrow checker. Il motivo è il Binding PHP: con ext-php-rs ogni oggetto PHP deve possedere i propri dati (`'static`), quindi un oggetto `Sheet` non può tenere un prestito dal `Reader` senza struct auto-referenziali. Lo stesso vale per il Writer (`start_sheet()` più `add_row()` sul Writer). Il prestito resta solo al livello della riga (`RowRef<'_>`), che il Binding converte in array PHP dentro la stessa chiamata.

## Considered Options

- *`SheetReader<'a>` preso in prestito*: è la forma idiomatica in Rust e impone "uno Sheet alla volta" a compile time, ma costringerebbe il Binding a usare `ouroboros` o puntatori grezzi, oppure a duplicare l'API in una variante posseduta.
- *Sheet posseduto con un handle condiviso (`Rc<RefCell<..>>`) verso il Workbook*: niente prestiti, ma costi e un controllo a runtime equivalente, con un'API meno chiara.
