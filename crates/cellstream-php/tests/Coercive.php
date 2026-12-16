<?php

// Without declare(strict_types=1): the calls of this file are in the coercive
// mode of PHP, which the Binding reads from the calling file (§7.2, Q10).

namespace CellStream\Tests;

final class Coercive
{
    /**
     * `new $class(...$arguments)`, called from this file.
     *
     * @template T of object
     * @param class-string<T> $class
     * @return T
     */
    public static function new(string $class, mixed ...$arguments): object
    {
        return new $class(...$arguments);
    }

    /** `$target->$method(...$arguments)`, or a static call for a class name, called from this file. */
    public static function call(object|string $target, string $method, mixed ...$arguments): mixed
    {
        return \is_string($target) ? $target::$method(...$arguments) : $target->$method(...$arguments);
    }

    /**
     * `$function(...$arguments)`, called from this file.
     *
     * @param callable-string $function
     */
    public static function callFunction(string $function, mixed ...$arguments): mixed
    {
        return $function(...$arguments);
    }
}
