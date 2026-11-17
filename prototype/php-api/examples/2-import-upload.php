<?php
// PROTOTYPE — use case: import an xls/xlsx/ods/csv uploaded by a user, row by row.

use CellStream\{Reader, CsvOptions, ErrorValue, EncryptedWorkbook, UnsupportedFormat, Exception as CellStreamException};

try {
    // tmp_name has no extension: the format is sniffed from the content.
    $reader = Reader::open(
        $_FILES['file']['tmp_name'],
        csv: new CsvOptions(delimiter: ';', encoding: 'Windows-1252'),   // only used if it turns out to be csv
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
