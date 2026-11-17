<?php
// PROTOTYPE — use case: convert a huge csv to xlsx, and dump every sheet of a workbook with formulas.

use CellStream\{Reader, Writer, Cell};

// 3a — csv → xlsx, constant memory. Values stay strings (no type inference by default [F]).
$in  = Reader::open('export.csv');
$out = Writer::create('export.xlsx');
$sheet = $out->addSheet('Dati');
foreach ($in->firstSheet()->rows() as $rowNumber => $row) {
    $sheet->addRow($row, at: $rowNumber);       // blank lines skipped in reading, kept as gaps in writing
}
$out->close();
$in->close();

// 3b — read every sheet, including formulas and number formats (cells() instead of rows()).
$reader = Reader::open('budget.xlsx');
foreach ($reader->sheets() as $s) {
    echo "== {$s->name}\n";
    foreach ($s->cells() as $rowNumber => $cells) {
        foreach ($cells as $col => $cell) {
            if ($cell?->formula !== null) {
                printf("%d:%d  %s = %s\n", $rowNumber, $col, $cell->formula, var_export($cell->value, true));
            }
        }
    }
    print_r($s->mergedRanges());       // only after the rows are consumed
}
$reader->close();
