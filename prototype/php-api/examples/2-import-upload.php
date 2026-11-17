<?php
// PROTOTYPE — use case: import an xls/xlsx/ods/csv uploaded by a user, row by row.

use CellStream\{Reader, Format, CsvOptions, ErrorValue, EncryptedWorkbook, UnsupportedFormat, Exception as CellStreamException};

try {
    // tmp_name has no extension: xls/xlsx/ods are sniffed from the content,
    // csv has no signature and must be declared (here from the original file name).
    $isCsv = strtolower(pathinfo($_FILES['file']['name'], PATHINFO_EXTENSION)) === 'csv';
    $reader = Reader::open(
        $_FILES['file']['tmp_name'],
        format: $isCsv ? Format::Csv : null,
        csv: new CsvOptions(delimiter: ';', encoding: 'Windows-1252'),   // ignored unless csv
    );
} catch (EncryptedWorkbook) {
    exit('Il file è protetto da password: rimuovi la protezione e riprova.');
} catch (UnsupportedFormat) {
    exit('Formato non supportato.');
}

try {
    foreach ($reader->firstSheet()->rows() as $rowNumber => $row) {
        if ($rowNumber === 1) {
            continue;                                   // header
        }
        [$code, $description, $qty, $price, $validFrom] = $row + array_fill(0, 5, null);

        if ($price instanceof ErrorValue) {
            $errors[] = "Riga $rowNumber: prezzo con errore {$price->code}";
            continue;
        }
        // $qty is int if the cell holds 3.0, $validFrom is DateTimeImmutable if formatted as date
        $insert->execute([$code, $description, $qty, $price, $validFrom?->format('Y-m-d')]);
    }
} catch (CellStreamException $e) {
    // CorruptWorkbook, MemoryBudgetExceeded, ...
    $errors[] = $e->getMessage();
} finally {
    $reader->close();
}

error_log(sprintf('cellstream native peak: %d KB', CellStream\memory_peak_usage() / 1024));
