<?php

declare(strict_types=1);

namespace CellStream\Tests;

use PHPUnit\Framework\Assert;

trait RunsPhp
{
    /**
     * Runs `$code` in a PHP of its own with the extension and the `$ini`
     * settings, for what a test cannot undo, such as tightening open_basedir,
     * with `$stdin` through a pipe.
     *
     * @param list<string> $ini
     * @return string what it prints, warnings included
     */
    private static function php(string $code, array $ini = [], string $stdin = ''): string
    {
        $extension = getenv('CELLSTREAM_EXTENSION');
        Assert::assertIsString($extension, 'scripts/php sets CELLSTREAM_EXTENSION');
        $command = [PHP_BINARY, '-n', '-d', "extension=$extension", '-d', 'display_errors=stdout'];
        foreach ($ini as $setting) {
            // Quoted: a bare `~`, as in the short TEMP of Windows
            // (C:\Users\RUNNER~1), is an operator of the ini syntax.
            [$name, $value] = explode('=', $setting, 2);
            $command[] = '-d';
            $command[] = "$name=\"$value\"";
        }
        $command[] = '-r';
        $command[] = $code;
        // The allocator of the C library, which stops on a double free.
        $env = ['USE_ZEND_ALLOC' => '0'] + getenv();
        $process = proc_open($command, [0 => ['pipe', 'r'], 1 => ['pipe', 'w']], $pipes, null, $env);
        Assert::assertIsResource($process);
        fwrite($pipes[0], $stdin);
        fclose($pipes[0]);
        $output = stream_get_contents($pipes[1]);
        Assert::assertSame(0, proc_close($process), (string) $output);

        return (string) $output;
    }
}
