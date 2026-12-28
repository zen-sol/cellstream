<?php

declare(strict_types=1);

namespace CellStream\Tests;

use CellStream\CorruptWorkbook;
use CellStream\EditRefused;
use CellStream\EncryptedWorkbook;
use CellStream\Exception;
use CellStream\InvalidUsage;
use CellStream\InvalidValue;
use CellStream\IoFailure;
use CellStream\LimitExceeded;
use CellStream\MemoryBudgetExceeded;
use CellStream\UnsupportedFormat;
use CellStream\WrongPassword;
use PHPUnit\Framework\Attributes\DataProvider;
use PHPUnit\Framework\Attributes\Group;
use PHPUnit\Framework\TestCase;

final class ExceptionTest extends TestCase
{
    /** @return iterable<string, array{class-string<Exception>, class-string<\Exception>}> */
    public static function classes(): iterable
    {
        // The table of spec §8.5.
        yield 'Io' => [IoFailure::class, \RuntimeException::class];
        yield 'UnsupportedFormat' => [UnsupportedFormat::class, \RuntimeException::class];
        yield 'Encrypted' => [EncryptedWorkbook::class, \RuntimeException::class];
        yield 'Corrupt' => [CorruptWorkbook::class, \RuntimeException::class];
        yield 'LimitExceeded' => [LimitExceeded::class, \DomainException::class];
        yield 'InvalidValue' => [InvalidValue::class, \DomainException::class];
        yield 'MemoryBudgetExceeded' => [MemoryBudgetExceeded::class, \RuntimeException::class];
        yield 'EditRefused' => [EditRefused::class, \RuntimeException::class];
        yield 'Usage' => [InvalidUsage::class, \LogicException::class];
    }

    public function testTheMarkerInterfaceIsAThrowable(): void
    {
        $interface = new \ReflectionClass(Exception::class);

        self::assertTrue($interface->isInterface());
        self::assertTrue($interface->implementsInterface(\Throwable::class));
    }

    /**
     * @param class-string<Exception> $class
     * @param class-string<\Exception> $parent
     */
    #[DataProvider('classes')]
    public function testEachKindHasAClassUnderItsSplParent(string $class, string $parent): void
    {
        $reflection = new \ReflectionClass($class);

        // InvalidFormula extends InvalidValue (#114), WrongPassword
        // EncryptedWorkbook (#32).
        $parents = [InvalidValue::class, EncryptedWorkbook::class];
        self::assertSame(!in_array($class, $parents, true), $reflection->isFinal());
        self::assertSame($parent, get_parent_class($class));
        self::assertTrue($reflection->implementsInterface(Exception::class));
    }

    public function testAWrongPasswordIsAnEncryptedWorkbook(): void
    {
        // Spec §8.5 (#32, user decision): existing code keeps working.
        self::assertSame(EncryptedWorkbook::class, get_parent_class(WrongPassword::class));
        self::assertTrue((new \ReflectionClass(WrongPassword::class))->isFinal());

        $exception = new WrongPassword('wrong', 7);

        self::assertSame(['wrong', 7], [$exception->getMessage(), $exception->getCode()]);
        self::assertNull($exception->getPart());
    }

    public function testPhpConstructsOneWithTheArgumentsOfException(): void
    {
        $previous = new \LogicException('cause');

        $exception = new CorruptWorkbook('broken', 7, $previous);

        self::assertSame('broken', $exception->getMessage());
        self::assertSame(7, $exception->getCode());
        self::assertSame($previous, $exception->getPrevious());
    }

    public function testOneConstructedByPhpKeepsAMessageThatIsNotUtf8(): void
    {
        // Spec §7.1 (7.16 R9, user decision): like \Exception.
        self::assertSame("caf\xe9", (new InvalidValue("caf\xe9"))->getMessage());
    }

    public function testOneConstructedByPhpHasNoLocation(): void
    {
        $exception = new InvalidValue('bad');

        self::assertNull($exception->getSheet());
        self::assertNull($exception->getRow());
        self::assertNull($exception->getRowIndex());
        self::assertNull($exception->getColumn());
        self::assertNull($exception->getColumnIndex());
        self::assertNull($exception->getPart());
        self::assertNull($exception->getOffset());
        self::assertNull($exception->getCsvLine());
        self::assertNull($exception->getCsvLineIndex());
    }

    public function testTheArgumentsDefaultLikeThoseOfException(): void
    {
        $exception = new InvalidUsage();

        self::assertSame('', $exception->getMessage());
        self::assertSame(0, $exception->getCode());
        self::assertNull($exception->getPrevious());
    }

    public function testThePreviousMustBeAThrowable(): void
    {
        $this->expectException(\TypeError::class);

        // @phpstan-ignore argument.type
        new IoFailure('x', 0, new \stdClass());
    }

    #[Group('test-hooks')]
    public function testAPanicIsAPlainErrorOutsideTheHierarchy(): void
    {
        // Spec §8.5 and §7.3; panic() exists only with the cargo feature
        // test-hooks, so only internal.stub.php has it.
        try {
            \CellStream\Internal\panic();
            self::fail('no panic');
        } catch (\Error $error) {
            self::assertSame(\Error::class, $error::class);
            self::assertStringStartsWith('Rust panic: ', $error->getMessage());
        }
    }

    public function testOneConstructedByPhpHasTheFileLineAndTraceOfItsCaller(): void
    {
        // Spec §8.5: as zend_default_exception_new fills a native one.
        $native = new \RuntimeException();
        $ours = new IoFailure();

        self::assertSame(__FILE__, $ours->getFile());
        self::assertSame($native->getLine() + 1, $ours->getLine());
        self::assertNotEmpty($ours->getTrace());
        self::assertSame($native->getTrace(), $ours->getTrace());
    }
}
