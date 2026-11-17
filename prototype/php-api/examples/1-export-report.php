<?php
// PROTOTYPE — use case: export a styled report from the DB straight to the browser.

use CellStream\{Writer, Format, Style, Font, Border, HAlign, Cell};

header('Content-Type: application/vnd.openxmlformats-officedocument.spreadsheetml.sheet');
header('Content-Disposition: attachment; filename="orders-2026.xlsx"');

$header = new Style(font: new Font(bold: true, color: '#FFFFFF'), fill: '#1F4E78', hAlign: HAlign::Center);
$money  = new Style(numberFormat: '#,##0.00 €');
$date   = new Style(numberFormat: 'dd/mm/yyyy');
$total  = $money->with(font: new Font(bold: true), border: new Border());

$writer = Writer::create('php://output', Format::Xlsx);
$sheet  = $writer->addSheet('Ordini 2026', columnWidths: [12, 40, 14, 14]);

$sheet->mergeCells('A1:D1');                       // before row 1 is written
$sheet->addRow(['Report ordini 2026'], $header);
$sheet->addRow(['Numero', 'Cliente', 'Data', 'Importo'], $header);

$n = 0;
foreach ($pdo->query('SELECT id, customer, created_at, amount FROM orders') as $o) {
    $sheet->addRow([
        $o['id'],
        $o['customer'],
        new Cell(new DateTimeImmutable($o['created_at']), style: $date),
        new Cell((float) $o['amount'], style: $money),
    ]);
    $n++;
}

$last = $n + 2;
$sheet->addRow([3 => new Cell(formula: "SUM(D3:D$last)", style: $total)]);

$writer->close();
