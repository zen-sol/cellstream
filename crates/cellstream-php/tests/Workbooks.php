<?php

declare(strict_types=1);

namespace CellStream\Tests;

trait Workbooks
{
    /** A file saved by Excel desktop or converted by LibreOffice. */
    private static function fixture(string $name): string
    {
        return __DIR__ . "/../../cellstream/tests/files/$name";
    }

    /** A path in the temporary directory that does not exist yet, ending with `$suffix`. */
    private static function temporaryPath(string $suffix = ''): string
    {
        return sys_get_temp_dir() . '/cellstream-' . bin2hex(random_bytes(8)) . $suffix;
    }

    /** A path for a file of the test, deleted at the end. */
    private static function temporary(string $extension): string
    {
        $path = self::temporaryPath(".$extension");
        register_shutdown_function(static fn() => @unlink($path));

        return $path;
    }

    private static function emptyDirectory(): string
    {
        $dir = self::temporaryPath();
        mkdir($dir);

        return $dir;
    }

    /**
     * A temporary ods with the `$parts`, by default one empty Sheet `S`, in a
     * ZIP of stored entries: PHP has no zip extension here.
     *
     * @param array<string, string> $parts
     */
    private static function ods(array $parts): string
    {
        $content = '<office:document-content xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" '
            . 'xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0"><office:body><office:spreadsheet>'
            . '<table:table table:name="S"/></office:spreadsheet></office:body></office:document-content>';
        $parts = array_merge(['mimetype' => 'application/vnd.oasis.opendocument.spreadsheet', 'content.xml' => $content], $parts);
        $zip = '';
        $directory = '';
        foreach ($parts as $name => $data) {
            // Version 2.0, no flags, stored, no time; CRC, sizes, name length.
            $fields = pack('vvvvvVVVv', 20, 0, 0, 0, 0, crc32($data), strlen($data), strlen($data), strlen($name));
            $directory .= "PK\x01\x02" . pack('v', 20) . $fields . pack('vvvvVV', 0, 0, 0, 0, 0, strlen($zip)) . $name;
            $zip .= "PK\x03\x04" . $fields . pack('v', 0) . $name . $data;
        }
        $zip .= $directory . "PK\x05\x06" . pack('vvvvVVv', 0, 0, count($parts), count($parts), strlen($directory), strlen($zip), 0);
        $path = (string) tempnam(sys_get_temp_dir(), 'cellstream');
        file_put_contents($path, $zip);

        return $path;
    }
}
