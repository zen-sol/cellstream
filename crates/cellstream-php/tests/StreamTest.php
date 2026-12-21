<?php

declare(strict_types=1);

namespace CellStream\Tests;

use CellStream\Format;
use CellStream\Internal\Stream;
use CellStream\IoFailure;
use CellStream\Reader;
use PHPUnit\Framework\Attributes\DataProvider;
use PHPUnit\Framework\Attributes\Group;
use PHPUnit\Framework\Attributes\RequiresOperatingSystem;
use PHPUnit\Framework\Attributes\RequiresOperatingSystemFamily;
use PHPUnit\Framework\TestCase;

use function CellStream\Internal\path;

// Every test but one needs the hooks of test-hooks.
#[Group('test-hooks')]
final class StreamTest extends TestCase
{
    use RunsPhp;

    /** @return iterable<string, array{string, ?string}> */
    public static function paths(): iterable
    {
        // Spec §7.2, $path.
        yield 'an absolute path' => ['/tmp/a.xlsx', '/tmp/a.xlsx'];
        yield 'a relative path' => ['a.xlsx', 'a.xlsx'];
        yield 'a drive with a backslash' => ['C:\x.xlsx', 'C:\x.xlsx'];
        yield 'a drive with a slash' => ['C:/x.xlsx', 'C:/x.xlsx'];
        yield 'file://' => ['file:///tmp/a.xlsx', '/tmp/a.xlsx'];
        yield 'FILE://, as PHP reads a scheme' => ['FILE:///tmp/a.xlsx', '/tmp/a.xlsx'];
        yield 'file:// with more slashes' => ['file:////tmp/a.xlsx', '/tmp/a.xlsx'];
        yield 'file://localhost/' => ['file://localhost/tmp/a.xlsx', '/tmp/a.xlsx'];
        yield 'file://LOCALHOST/ with more slashes' => ['file://LOCALHOST///tmp/a.xlsx', '/tmp/a.xlsx'];
        yield 'php://output' => ['php://output', null];
        yield 'php://stdin' => ['php://stdin', null];
        yield 'data://' => ['data://text/plain,abc', null];
        yield 'php://filter' => ['php://filter/read=string.toupper/resource=/tmp/a', null];
        yield 'a scheme with + - .' => ['a.b+c-d://x', null];
    }

    #[DataProvider('paths')]
    public function testAPathIsAUrlOnlyWithASchemeOfTwoCharactersOrMore(string $path, ?string $expected): void
    {
        self::assertSame($expected, path($path));
    }

    /** @return iterable<string, array{string}> */
    public static function remoteHosts(): iterable
    {
        // Spec §7.2: text after file:// that does not start with /.
        yield 'a host' => ['file://example.com/tmp/a.xlsx'];
        yield 'localhost without a slash' => ['file://localhost'];
        yield 'nothing' => ['file://'];
    }

    #[DataProvider('remoteHosts')]
    public function testAFileUrlWithAHostOtherThanLocalhostIsAnIoFailure(string $path): void
    {
        $this->expectException(IoFailure::class);

        path($path);
    }

    /** @return iterable<string, array{string, string}> */
    public static function windowsPaths(): iterable
    {
        // Spec §7.2, the table of fopen() on Windows.
        yield 'file:///C:/' => ['file:///C:/x.xlsx', 'C:/x.xlsx'];
        yield 'file:///c:/' => ['file:///c:/x.xlsx', 'c:/x.xlsx'];
        yield 'file:///C:\\' => ['file:///C:\x.xlsx', 'C:\x.xlsx'];
        yield 'file://C:/' => ['file://C:/x.xlsx', 'C:/x.xlsx'];
        yield 'file:////C:/' => ['file:////C:/x.xlsx', 'C:/x.xlsx'];
        yield 'file://localhost/C:/' => ['file://localhost/C:/x.xlsx', 'C:/x.xlsx'];
        yield 'file://LOCALHOST//C:/' => ['file://LOCALHOST//C:/x.xlsx', 'C:/x.xlsx'];
        yield 'file:///C|/, not a drive' => ['file:///C|/x.xlsx', '/C|/x.xlsx'];
        yield 'file://localhost/C|/, not a drive' => ['file://localhost/C|/x.xlsx', '/C|/x.xlsx'];
        yield 'file:////host/share/, not UNC' => ['file:////host/share/x.xlsx', '/host/share/x.xlsx'];
        yield 'file:///\\\\host\\share\\, not UNC' => ['file:///\\\\host\share\x.xlsx', '/\\\\host\share\x.xlsx'];
    }

    #[DataProvider('windowsPaths')]
    #[RequiresOperatingSystemFamily('Windows')]
    public function testAFileUrlWithADriveIsTheDriveOnWindowsAsInFopen(string $path, string $expected): void
    {
        self::assertSame($expected, path($path));
    }

    /** @return iterable<string, array{string}> */
    public static function windowsRemoteHosts(): iterable
    {
        // Spec §7.2, the table of fopen() on Windows.
        yield 'file://C|/' => ['file://C|/x.xlsx'];
        yield 'file://host/share/' => ['file://host/share/x.xlsx'];
        yield 'file://\\\\host\\share\\' => ['file://\\\\host\share\x.xlsx'];
    }

    #[DataProvider('windowsRemoteHosts')]
    #[RequiresOperatingSystemFamily('Windows')]
    public function testAFileUrlWithAHostIsAnIoFailureOnWindowsAsInFopen(string $path): void
    {
        $this->expectException(IoFailure::class);

        path($path);
    }

    #[RequiresOperatingSystemFamily('Windows')]
    public function testAFileUrlWithADriveOpensTheFileOnWindows(): void
    {
        $file = sys_get_temp_dir() . '\cellstream-514.csv';
        file_put_contents($file, "a\n");
        $url = 'file:///' . str_replace('\\', '/', $file);

        try {
            $rows = iterator_to_array(Reader::open($url, format: Format::Csv)->firstSheet()->rows());
        } finally {
            unlink($file);
        }

        self::assertSame([1 => ['a']], $rows);
    }

    public function testANulByteIsAValueErrorAsInFopen(): void
    {
        $this->expectException(\ValueError::class);
        $this->expectExceptionMessage('$path must not contain any null bytes');

        path("/tmp/a\0.xlsx");
    }

    // Every PHP_OS but WINNT.
    #[RequiresOperatingSystem('^(?!WIN)')]
    public function testAPathThatIsNotUtf8KeepsItsBytes(): void
    {
        self::assertSame("/tmp/caf\xE9.xlsx", path("/tmp/caf\xE9.xlsx"));
        self::assertSame("/tmp/caf\xE9.xlsx", path("file:///tmp/caf\xE9.xlsx"));
    }

    #[RequiresOperatingSystemFamily('Windows')]
    public function testAPathThatIsNotUtf8IsAnIoFailureOnWindows(): void
    {
        $this->expectException(IoFailure::class);

        Reader::open("caf\xE9.xlsx");
    }

    public function testAPathOutsideOpenBasedirFailsWithTheWarningOfPhp(): void
    {
        $allowed = sys_get_temp_dir();

        $output = self::php(<<<'PHP'
            try {
                CellStream\Internal\path('file:///etc/hostname');
            } catch (Exception $e) {
                echo get_class($e), ': ', $e->getMessage(), "\n";
            }
            PHP, ["open_basedir=$allowed"]);

        // Spec §7.2: IoFailure from Reader::open, an \Exception from the hook.
        self::assertStringContainsString('open_basedir restriction in effect. File(/etc/hostname)', $output);
        self::assertStringContainsString('Exception: /etc/hostname is outside open_basedir', $output);
    }

    public function testAPathInsideOpenBasedirIsAllowed(): void
    {
        $allowed = sys_get_temp_dir();

        $output = self::php("echo CellStream\\Internal\\path('$allowed/a.xlsx');", ["open_basedir=$allowed"]);

        self::assertSame("$allowed/a.xlsx", $output);
    }

    public function testAUrlIsReadThroughTheStreamsOfPhp(): void
    {
        // The base64 of #460, without an API of its own.
        $stream = new Stream('data://application/octet-stream;base64,' . base64_encode('cellstream'), 'rb');

        self::assertSame('cellstream', $stream->read(100));
    }

    public function testDroppingAStreamClosesItSoThatAWriteFilterEmitsItsTail(): void
    {
        // Spec §7.2 and #460: the padding of base64 comes only on closing.
        $file = tempnam(sys_get_temp_dir(), 'cellstream');
        $stream = new Stream("php://filter/write=convert.base64-encode/resource=$file", 'wb');
        $stream->write('cellstream');

        unset($stream);

        self::assertSame('Y2VsbHN0cmVhbQ==', file_get_contents($file));
        unlink($file);
    }

    public function testAUrlThatCannotBeOpenedFailsAfterTheWarningOfPhp(): void
    {
        error_clear_last();
        try {
            @new Stream('php://filter/resource=/nowhere/a.xlsx', 'rb');
            self::fail('no exception');
        } catch (\Exception $e) {
            self::assertSame('cannot open php://filter/resource=/nowhere/a.xlsx', $e->getMessage());
        }

        self::assertStringContainsString('Failed to open stream', error_get_last()['message'] ?? '');
    }

    public function testAStreamHeldUntilShutdownDoesNotCrash(): void
    {
        // PHP closes every stream before it frees the objects that hold one,
        // and a static property lives until then. Closing it again reads
        // freed memory, which only valgrind sees: PHP's in_free, left at 1,
        // returns early.
        $output = self::php(<<<'PHP'
            final class Holder
            {
                public static ?CellStream\Internal\Stream $stream = null;
            }
            Holder::$stream = new CellStream\Internal\Stream('data://text/plain,abc', 'rb');
            echo 'ok';
            PHP);

        self::assertSame('ok', $output);
    }

    public function testAStreamSeeksFromTheStartTheCurrentPositionAndTheEnd(): void
    {
        $stream = new Stream('data://text/plain,cellstream', 'rb');

        self::assertTrue($stream->seekable());
        self::assertSame(4, $stream->seek(-6, SEEK_END));
        self::assertSame('stream', $stream->read(100));
        self::assertSame(2, $stream->seek(2, SEEK_SET));
        self::assertSame(4, $stream->seek(2, SEEK_CUR));
        self::assertSame('st', $stream->read(2));
    }

    public function testPhpOutputCannotSeek(): void
    {
        self::assertFalse((new Stream('php://output', 'wb'))->seekable());
    }

    public function testPhpStdinFromAPipeCannotSeek(): void
    {
        // Spec §7.2: it goes through spool.
        $output = self::php("var_export((new CellStream\\Internal\\Stream('php://stdin', 'rb'))->seekable());");

        self::assertSame('false', $output);
    }
}
