<?php

declare(strict_types=1);

namespace CellStream\Tests;

use CellStream\Database;
use CellStream\Editor;
use CellStream\Export;
use CellStream\Format;
use CellStream\Reader;
use CellStream\Writer;
use PHPUnit\Framework\Attributes\DataProvider;
use PHPUnit\Framework\Attributes\Group;
use PHPUnit\Framework\TestCase;

use function CellStream\convert;
use function CellStream\Internal\path;
use function CellStream\Internal\temp_dir;

/**
 * Spec §7.2: a relative path starts from the directory of PHP, which in a ZTS
 * build is one per thread and not that of the process.
 */
final class RelativePathTest extends TestCase
{
    use RunsPhp;
    use Workbooks;

    private string $before;

    private string $directory;

    protected function setUp(): void
    {
        $this->before = (string) getcwd();
        $this->directory = self::emptyDirectory();
        chdir($this->directory);
        file_put_contents('in.csv', "h\n1\n");
        mkdir('sub/inner', recursive: true);
    }

    protected function tearDown(): void
    {
        ini_restore('cellstream.temp_dir');
        chdir($this->before);
        array_map(unlink(...), glob("$this->directory/*.*") ?: []);
        rmdir("$this->directory/sub/inner");
        rmdir("$this->directory/sub");
        rmdir($this->directory);
    }

    public function testTheReader(): void
    {
        self::assertSame(['h'], Reader::open('in.csv', Format::Csv)->firstSheet()->rows()->current());
    }

    public function testTheWriter(): void
    {
        $writer = Writer::create('out.csv');
        $writer->addSheet('S')->addRow(['new']);
        $writer->close();

        self::assertStringContainsString('new', (string) file_get_contents("$this->directory/out.csv"));
    }

    public function testTheEditorOpensAndSaves(): void
    {
        $editor = Editor::open('in.csv', Format::Csv);
        $editor->setCell('A1', 'changed');
        $editor->save('sub/../out.csv');

        self::assertStringContainsString('changed', (string) file_get_contents("$this->directory/out.csv"));
        self::assertSame("h\n1\n", file_get_contents("$this->directory/in.csv"));
    }

    public function testAConversion(): void
    {
        convert('in.csv', 'out.xlsx', fromFormat: Format::Csv);

        self::assertFileExists("$this->directory/out.xlsx");
    }

    /** @return iterable<string, array{\Closure(string, string): mixed}> */
    public static function exports(): iterable
    {
        yield 'json' => [static fn(string $from, string $to) => Export::json($from, $to, headerRow: 1, sheet: 0, fromFormat: Format::Csv)];
        yield 'jsonLines' => [static fn(string $from, string $to) => Export::jsonLines($from, $to, headerRow: 1, sheet: 0, fromFormat: Format::Csv)];
        yield 'tsv' => [static fn(string $from, string $to) => Export::tsv($from, $to, headerRow: 1, sheet: 0, fromFormat: Format::Csv)];
        yield 'markdown' => [static fn(string $from, string $to) => Export::markdown($from, $to, headerRow: 1, sheet: 0, fromFormat: Format::Csv)];
        yield 'xml' => [static fn(string $from, string $to) => Export::xml($from, $to, headerRow: 1, sheet: 0, fromFormat: Format::Csv)];
        yield 'sql' => [static fn(string $from, string $to) => Export::sql($from, $to, headerRow: 1, sheet: 0, database: Database::Sqlite, table: 't', fromFormat: Format::Csv)];
    }

    /** @param \Closure(string, string): mixed $export */
    #[DataProvider('exports')]
    public function testAnExport(\Closure $export): void
    {
        $export('in.csv', 'out.txt');

        self::assertFileExists("$this->directory/out.txt");
    }

    public function testTheTempDirOfTheArgument(): void
    {
        // Spec §7.2: a pipe is copied to the temporary directory, which must
        // exist. A new PHP starts in the directory of the test, hence `sub`.
        $output = self::php(
            'chdir(' . var_export("$this->directory/sub", true) . ');'
            . "echo CellStream\\Reader::open('php://stdin', CellStream\\Format::Csv, tempDir: 'inner')"
            . '->firstSheet()->rows()->current()[0];',
            stdin: 'piped',
        );

        self::assertSame('piped', $output);
    }

    #[Group('test-hooks')]
    public function testTheTempDirOfTheSetting(): void
    {
        ini_set('cellstream.temp_dir', 'sub');

        self::assertSame(getcwd() . \DIRECTORY_SEPARATOR . 'sub', temp_dir());
    }

    #[Group('test-hooks')]
    public function testAnEmptyPathStaysEmpty(): void
    {
        // Never the directory itself.
        self::assertSame('', path(''));
    }
}
