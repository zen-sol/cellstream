<?php

declare(strict_types=1);

namespace CellStream\Tests;

use CellStream\IoFailure;
use PHPUnit\Framework\Attributes\DataProvider;
use PHPUnit\Framework\Attributes\Group;
use PHPUnit\Framework\Attributes\RequiresOperatingSystem;
use PHPUnit\Framework\Attributes\RequiresOperatingSystemFamily;
use PHPUnit\Framework\TestCase;

use function CellStream\Internal\memory_budget;
use function CellStream\Internal\temp_dir;

final class IniTest extends TestCase
{
    protected function tearDown(): void
    {
        ini_restore('cellstream.memory_budget');
        ini_restore('cellstream.temp_dir');
    }

    public function testTheDefaultsAre64MAndAnEmptyTempDir(): void
    {
        self::assertSame('64M', ini_get('cellstream.memory_budget'));
        self::assertSame('', ini_get('cellstream.temp_dir'));
    }

    public function testTheScriptCanChangeBoth(): void
    {
        self::assertSame('64M', ini_set('cellstream.memory_budget', 'anything'));
        self::assertSame('', ini_set('cellstream.temp_dir', '/nowhere'));

        self::assertSame('anything', ini_get('cellstream.memory_budget'));
        self::assertSame('/nowhere', ini_get('cellstream.temp_dir'));
    }

    public function testIniRestoreBringsBackTheDefaults(): void
    {
        ini_set('cellstream.memory_budget', '5M');
        ini_set('cellstream.temp_dir', '/nowhere');

        ini_restore('cellstream.memory_budget');
        ini_restore('cellstream.temp_dir');

        self::assertSame('64M', ini_get('cellstream.memory_budget'));
        self::assertSame('', ini_get('cellstream.temp_dir'));
    }

    #[Group('test-hooks')]
    public function testTheDefaultBudgetIs64MiB(): void
    {
        self::assertSame(64 * 1024 * 1024, memory_budget());
    }

    /** @return iterable<string, array{string, int}> */
    public static function budgets(): iterable
    {
        yield 'the minimum' => ['1M', 1024 * 1024];
        yield 'kibibytes' => ['2048K', 2048 * 1024];
        yield 'gibibytes' => ['1G', 1024 * 1024 * 1024];
        yield 'bytes' => ['1048576', 1024 * 1024];
        yield 'a lowercase suffix' => ['2m', 2 * 1024 * 1024];
        yield 'spaces around' => [" 3M\t", 3 * 1024 * 1024];
    }

    #[DataProvider('budgets')]
    #[Group('test-hooks')]
    public function testTheBudgetReadsTheNotationOfMemoryLimit(string $setting, int $bytes): void
    {
        ini_set('cellstream.memory_budget', $setting);

        self::assertSame($bytes, memory_budget());
    }

    /** @return iterable<string, array{string}> */
    public static function invalidBudgets(): iterable
    {
        yield 'not a quantity' => ['lots'];
        yield 'an unknown suffix' => ['12Q'];
        yield 'empty' => [''];
        yield 'unlimited' => ['-1'];
        yield 'zero' => ['0'];
        yield 'below 1 MiB' => ['1023K'];
        yield 'hexadecimal' => ['0x10M'];
        yield 'a sign' => ['+2M'];
        yield 'a space before the suffix' => ['2 M'];
        yield 'beyond the integers' => ['99999999999999999999G'];
    }

    #[DataProvider('invalidBudgets')]
    #[Group('test-hooks')]
    public function testAnUnusableBudgetIsAValueErrorNamingTheIni(string $setting): void
    {
        ini_set('cellstream.memory_budget', $setting);

        $this->expectException(\ValueError::class);
        $this->expectExceptionMessage('cellstream.memory_budget');

        memory_budget();
    }

    #[Group('test-hooks')]
    public function testAnEmptyTempDirIsTheOneOfPhp(): void
    {
        self::assertSame(sys_get_temp_dir(), temp_dir());
    }

    #[Group('test-hooks')]
    public function testASetTempDirIsTakenAsItIs(): void
    {
        // On Windows a drive makes it absolute.
        $dir = (\PHP_OS_FAMILY === 'Windows' ? 'C:' : '') . '/does/not/exist';
        ini_set('cellstream.temp_dir', $dir);

        self::assertSame($dir, temp_dir());
    }

    // Every PHP_OS but WINNT.
    #[RequiresOperatingSystem('^(?!WIN)')]
    #[Group('test-hooks')]
    public function testATempDirThatIsNotUtf8KeepsItsBytes(): void
    {
        // Spec §7.2: as $tempDir, a path of bytes on Linux and macOS.
        ini_set('cellstream.temp_dir', "/tmp/caf\xE9");

        self::assertSame("/tmp/caf\xE9", temp_dir());
    }

    #[RequiresOperatingSystemFamily('Windows')]
    #[Group('test-hooks')]
    public function testATempDirThatIsNotUtf8IsAnIoFailureOnWindows(): void
    {
        ini_set('cellstream.temp_dir', "caf\xE9");

        $this->expectException(IoFailure::class);

        temp_dir();
    }

    #[Group('test-hooks')]
    public function testATempDirWithANulByteIsAValueErrorNamingTheIni(): void
    {
        ini_set('cellstream.temp_dir', "/tmp/a\0b");

        $this->expectException(\ValueError::class);
        $this->expectExceptionMessage('cellstream.temp_dir must not contain any null bytes');

        temp_dir();
    }
}
