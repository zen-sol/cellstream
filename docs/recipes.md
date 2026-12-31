# Recipes

Common jobs in PHP. Each one works with `.xlsx`, `.xls`, `.ods` and `.csv`: the extension of the file decides the format when you write, its content when you read (a csv must be declared).

- [Export a database query](#export-a-database-query)
- [Send a file to the browser](#send-a-file-to-the-browser)
- [Import a file and report the errors row by row](#import-a-file-and-report-the-errors-row-by-row)
- [Export a sheet to JSON, SQL, Markdown, XML or TSV](#export-a-sheet-to-json-sql-markdown-xml-or-tsv)
- [Fill a template](#fill-a-template)
- [Add rows to a log](#add-rows-to-a-log)
- [Add a sheet to a workbook](#add-a-sheet-to-a-workbook)
- [Files with a password](#files-with-a-password)
- [Format a report](#format-a-report)
- [Read and write a European csv](#read-and-write-a-european-csv)
- [Come from PhpSpreadsheet or OpenSpout](#come-from-phpspreadsheet-or-openspout)

## Export a database query

Rows are written as they arrive, so the size of the export does not matter, as long as the database driver does not load the whole result first. With MySQL that means an unbuffered query.

```php
use CellStream\Writer;

$pdo->setAttribute(PDO::MYSQL_ATTR_USE_BUFFERED_QUERY, false); // MySQL only
$query = $pdo->query('SELECT id, customer, created_at, total FROM orders');

$writer = Writer::create('orders.xlsx');
$sheet = $writer->addSheet('Orders');
$sheet->addRow(['Id', 'Customer', 'Created', 'Total']);
while ($order = $query->fetch(PDO::FETCH_ASSOC)) {
    $sheet->addRow([
        (int) $order['id'],
        $order['customer'],
        new DateTimeImmutable($order['created_at']),
        (float) $order['total'],
    ]);
}
$writer->close();
```

The type of the PHP value is the type of the cell: a number that the database gives as a string stays text in Excel until you cast it.

An xls holds 65,536 rows in a sheet, xlsx and ods 1,048,576. One row more is a `LimitExceeded`: start another sheet with `addSheet()` before it.

## Send a file to the browser

Write to `php://output`, and name the format, since there is no extension to take it from.

```php
use CellStream\{Format, Writer};

header('Content-Type: application/vnd.openxmlformats-officedocument.spreadsheetml.sheet');
header('Content-Disposition: attachment; filename="orders.xlsx"');

$writer = Writer::create('php://output', format: Format::Xlsx);
$writer->addSheet('Orders')->addRow(['Id', 'Customer']);
$writer->close();
```

In **Laravel**:

```php
return response()->streamDownload(function () {
    $writer = Writer::create('php://output', format: Format::Xlsx);
    $sheet = $writer->addSheet('Orders');
    foreach (Order::query()->lazyById() as $order) {
        $sheet->addRow([$order->id, $order->customer, $order->created_at]);
    }
    $writer->close();
}, 'orders.xlsx');
```

In **Symfony**, put the same code in the callback of a `StreamedResponse`.

## Import a file and report the errors row by row

`rows()` gives each row with its number in the file, the one the user sees in Excel. An exception of cellstream says where the file is broken.

```php
use CellStream\{Exception, Reader};

$errors = [];
try {
    $reader = Reader::open($path);
    foreach ($reader->firstSheet()->rows() as $number => $row) {
        if ($number === 1) {
            continue; // the header
        }
        [$name, $email, $born] = $row + [null, null, null];
        if (!is_string($email) || !filter_var($email, FILTER_VALIDATE_EMAIL)) {
            $errors[] = "Row $number: the e-mail is not valid";
            continue;
        }
        if (!$born instanceof DateTimeImmutable) {
            $errors[] = "Row $number: the date is missing or is not a date";
            continue;
        }
        // save $name, $email, $born
    }
} catch (Exception $e) {
    $errors[] = 'The file cannot be read: ' . $e->getMessage();
}
```

- A row is as long as its last filled cell, hence the `+ [null, null, null]`.
- Empty rows are skipped, and the numbers of the others do not change. `rows(skipEmptyRows: false)` gives them as `[]`.
- A file that is not a spreadsheet is an `UnsupportedFormat`, one with a password an `EncryptedWorkbook`, a broken one a `CorruptWorkbook`: catch them one by one to give each its message.

## Export a sheet to JSON, SQL, Markdown, XML or TSV

One call for each format, one row at a time, in constant memory. `headerRow` is the number of the row with the names of the fields, as Excel shows it, or `null` if there is none: it has no default, and only the rows below it are exported.

```php
use CellStream\{Database, Export};

Export::json('orders.xlsx', 'orders.json', headerRow: 1);         // every sheet
Export::markdown('orders.xlsx', 'orders.md', headerRow: 1);       // every sheet
Export::jsonLines('orders.xlsx', 'orders.jsonl', 1, 'Orders');    // one sheet, by name
Export::xml('orders.xlsx', 'orders.xml', 1, 0);                   // or by index, from 0
Export::tsv('orders.xlsx', 'orders.tsv', 1, 0);
Export::sql('orders.xlsx', 'orders.sql', 1, 0, Database::MySql, 'orders');
```

JSON is read back as it is:

```php
$workbook = json_decode(file_get_contents('orders.json'), true);
foreach ($workbook['sheets'][0]['rows'] as $row) {
    echo $row['row'], ': ', $row['values']['Customer'], "\n";
}
```

The SQL is an `INSERT` for each row, in one transaction. Create the table first, then load the file with the client of its database:

```sh
mysql --default-character-set=utf8mb4 shop < orders.sql
psql -v ON_ERROR_STOP=1 -f orders.sql shop
sqlite3 -bail shop.db < orders.sql
```

- `mysql` must read the file as UTF-8, and `sqlite3` without `-bail` goes on after an error and keeps the other rows.
- Dates are in ISO 8601 (`2026-12-25T10:30:00`). An empty cell and an error such as `#N/A` are `null`, or an empty field in TSV and Markdown.
- Formulas are beside the values in JSON and XML. The other formats have no place for them: the report that every method returns, the same as that of `convert()`, counts them, unless you ask for `valuesOnly: true`.
- A TSV keeps a text that starts with `=` as it is, and a spreadsheet that opens the file runs it as a formula: if it holds text written by your users, add `escapeFormulas: true`.

## Fill a template

Make the invoice in Excel, with its logo, styles and formulas, then write only the data in it. An ods made with LibreOffice works the same way.

```php
use CellStream\{EditRefused, Editor};

$lines = [['Pen', 10, 1.5], ['Notebook', 2, 4.0]];

$editor = Editor::open('invoice-template.xlsx');
$editor->setCell('B2', 'Ada');
$editor->setCell('B3', new DateTimeImmutable('2026-12-29'));
foreach ($lines as $i => [$item, $quantity, $price]) {
    $row = 6 + $i;
    $editor->setCellAt($row, 1, $item); // row and column from 1: column 1 is A
    $editor->setCellAt($row, 2, $quantity);
    $editor->setCellAt($row, 3, $price);
}
try {
    $editor->save('invoice-0042.xlsx'); // the template stays as it was
} catch (EditRefused $e) {
    echo $e->getMessage(); // for example a cell hidden by a merge, with its sheet and cell
}
```

- A cell keeps its style, so format the empty cells of the template.
- Rows are not inserted: leave in the template as many as the longest invoice needs.
- A total such as `=SUM(D6:D30)` has no result until Excel or LibreOffice opens the file: a program that does not calculate, cellstream included, reads it empty.

## Add rows to a log

`appendRow()` adds after the last row with a value or a formula. Memory does not grow, whatever the file and the rows are.

```php
use CellStream\Editor;

$editor = Editor::open('log.xlsx');
$editor->selectSheet('Log');
foreach ($events as [$user, $action]) {
    $editor->appendRow([new DateTimeImmutable(), $user, $action]);
}
$editor->save(); // over log.xlsx
```

- The file must exist: create it the first time with `Writer`.
- Every `save()` writes the whole file again, so add the rows in batches, not one call to `save()` for each.
- There is no lock: if two processes change the same file at once, the rows of the one that saves first are lost. Let one process write, or take a lock with `flock()` on another file.
- Rows just below a table of Excel without a totals row make it larger.
- A csv works too: `Editor::open('log.csv', format: Format::Csv)`, with `csv: new CsvOptions(...)` for another delimiter or encoding. The rows that are there stay byte for byte.

## Add a sheet to a workbook

`Editor` also changes the sheets, the column widths, the merged cells and the document properties of an xlsx, xls or ods.

```php
use CellStream\{DocumentProperties, Editor};

$editor = Editor::open('sales.xlsx');
$editor->addSheet('December', columnWidths: [0 => 30], active: true, frozenRows: 1);
$editor->appendRow(['Customer', 'Total']); // the new sheet is the current one
$editor->appendRow(['Ada', 1280.5]);
$editor->mergeCells('D1:E1');
$editor->renameSheet('Summary', 'Year 2026'); // formulas that cite it follow
$editor->removeSheet('Draft');
$editor->setProperties(new DocumentProperties(title: 'Sales 2026'));
$editor->save();
```

- Sheets are added after the last one.
- A sheet that the rest of the file uses cannot be removed: see the [limits of editing](limitations.md#editing-with-editor).
- A csv has one sheet and no widths, merged cells or properties.

## Files with a password

```php
use CellStream\{EncryptedWorkbook, Reader, Writer, WrongPassword};
use function CellStream\convert;

try {
    $reader = Reader::open('salaries.xlsx', password: $password);
} catch (WrongPassword) {
    // the password is not the right one
} catch (EncryptedWorkbook) {
    // there is a password, and none was given
}

$writer = Writer::create('salaries-new.xlsx', password: $password);

convert('salaries.xls', 'salaries.xlsx', fromPassword: $old, toPassword: $new);
convert('salaries.xlsx', 'salaries.csv', fromPassword: $old, removePassword: true); // anyone can read it
```

- An xlsx and an ods can be written with a password, an xls and a csv cannot. Excel does not open an ods with a password; LibreOffice does.
- `convert()` never makes a protected file readable by mistake: without `toPassword` or `removePassword` it throws an `InvalidUsage`.

## Format a report

A `Style` belongs to a row, as the second argument of `addRow()`, or to a cell. Create each one once, outside the loop, and use it again.

```php
use CellStream\{Cell, Font, HAlign, Style, Writer};

$header = new Style(font: new Font(bold: true, color: 'FFFFFF'), fill: '16202E', hAlign: HAlign::Center);
$date = new Style(numberFormat: 'dd/mm/yyyy');
$euro = new Style(numberFormat: '#,##0.00 "€"');
$total = $euro->with(font: new Font(bold: true));

$sales = [['2026-12-01', 'Ada', 1280.5], ['2026-12-02', 'Grace', 640.0]];

$writer = Writer::create('report.xlsx');
$sheet = $writer->addSheet('December', columnWidths: [0 => 12, 1 => 24, 2 => 14]);
$sheet->addRow(['Date', 'Customer', 'Total'], $header);
foreach ($sales as [$day, $customer, $amount]) {
    $sheet->addRow([
        new Cell(new DateTimeImmutable($day), style: $date),
        $customer,
        new Cell($amount, style: $euro),
    ]);
}
$last = count($sales) + 1;
$sum = array_sum(array_column($sales, 2));
$sheet->addRow([null, 'Total', new Cell($sum, formula: "=SUM(C2:C$last)", style: $total)]);
$writer->close();
```

cellstream does not calculate formulas: the first argument of a `Cell` with a formula is its result, which is what a program that does not calculate shows. Excel calculates it again when it needs to.

For more than one font in the same cell, give a `RichText`: a string has the font of the cell, a `TextRun` its own.

```php
use CellStream\{Font, RichText, TextRun};

$sheet->addRow([new RichText(['Total ', new TextRun('due', new Font(bold: true))])]);
```

A cell read with such a string has the text as its `$value` and the runs as its `$richText`.

## Read and write a European csv

In much of Europe Excel separates the columns with `;` and the decimals with a comma.

```php
use CellStream\{CsvOptions, Format, Reader, Writer};

$csv = new CsvOptions(delimiter: ';', decimalSeparator: ',', inferTypes: true, bom: true);

$writer = Writer::create('prices.csv', csv: $csv);
$sheet = $writer->addSheet('Prices');
$sheet->addRow(['Article', 'Price']);
$sheet->addRow(['Pen', 1.5]); // Pen;1,5
$writer->close();

$reader = Reader::open('prices.csv', format: Format::Csv, csv: $csv);
foreach ($reader->firstSheet()->rows() as $number => $row) {
    // 2 => ['Pen', 1.5]
}
$reader->close();
```

- `inferTypes` turns `1,5` into a number; without it every field is a string.
- Dates such as `01/03/2024` and numbers such as `1.234,5` stay strings until you say how to read them: add `dateOrder: DateOrder::DayMonthYear, dateSeparator: '/', thousandsSeparator: '.'`.
- `bom` lets Excel recognize UTF-8, so that accents show right.
- A csv from an old program may need `encoding: 'Windows-1252'`.
- If a csv holds text written by your users, add `escapeFormulas: true`: a field that starts with `=` would otherwise run as a formula in Excel.

## Come from PhpSpreadsheet or OpenSpout

cellstream works like OpenSpout, one row after the other, and has the formats of PhpSpreadsheet. It does not load a file in memory: `Editor` changes an existing xlsx, ods, xls or csv in a streaming pass, and does not give the values, which you read with a `Reader`. To change another format, read it and write another file.

| | PhpSpreadsheet | OpenSpout | cellstream |
|---|---|---|---|
| Open | `IOFactory::load($path)` | `$reader->open($path)` | `Reader::open($path)` |
| First sheet | `$book->getSheet(0)` | the first of `getSheetIterator()` | `$reader->firstSheet()` |
| The sheet that was open in Excel | `$book->getActiveSheet()` | the one with `$sheet->isActive()` | `$reader->activeSheet()` |
| Rows | `$sheet->getRowIterator()` | `$sheet->getRowIterator()` | `$sheet->rows()` |
| A date read | a number, to convert | a date | a `DateTimeImmutable` |
| Write a row | `$sheet->fromArray($row, null, 'A1')` | `$writer->addRow(Row::fromValues($row))` | `$sheet->addRow($row)` |
| Save | `IOFactory::createWriter($book, 'Xlsx')->save($path)` | `$writer->close()` | `$writer->close()` |

Three differences to know:

- **Rows go down only.** There is no `setCellValue('B7', …)` after row 7 has passed. `addRow($row, at: 7)` skips ahead.
- **A string is a string.** `'=A1+B1'` stays text: a formula is `new Cell($result, formula: '=A1+B1')`.
- **`close()` is required.** Without it the file is discarded, and what was at that path stays as it was.
