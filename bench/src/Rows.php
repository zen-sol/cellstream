<?php

declare(strict_types=1);

namespace CellStream\Bench;

use DateTimeImmutable;

/**
 * The rows of the datasets of §11, the same for every library and for the
 * Rust port of `criterion`: column i has the type i mod 5 (integer, float,
 * string, bool, date), each Value drawn in order from xorshift128+.
 */
final class Rows
{
    private const ALPHABET = 'abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789';
    private const POOL = 1000;
    /** 2000-01-01T00:00:00Z. */
    private const EPOCH = 946_684_800;

    /**
     * The rows, each the list of its Values and the list of their Style
     * indexes, 0 to 7, empty without Styles.
     *
     * @param bool $pool the strings drawn from 1000 strings made at the start
     * @param bool $styled a Style index after each Value
     * @return \Generator<int, array{list<int|float|string|bool|DateTimeImmutable>, list<int>}>
     */
    public static function generate(int $seed, int $rows, int $columns = 20, bool $pool = false, bool $styled = false): \Generator
    {
        $rng = new Rng($seed);
        $strings = [];
        if ($pool) {
            for ($i = 0; $i < self::POOL; $i++) {
                $strings[] = self::string($rng);
            }
        }
        for ($row = 0; $row < $rows; $row++) {
            $values = [];
            $styles = [];
            for ($column = 0; $column < $columns; $column++) {
                $u = $rng->below53();
                $values[] = match ($column % 5) {
                    0 => $u % 2_000_001 - 1_000_000,
                    1 => ($u % 100_000_000) / 100.0,
                    2 => $pool ? $strings[$u % self::POOL] : self::string($rng, $u),
                    3 => $u % 2 === 1,
                    default => new DateTimeImmutable('@' . (self::EPOCH + ($u % 36_525) * 86_400)),
                };
                if ($styled) {
                    $styles[] = $rng->below53() % 8;
                }
            }
            yield [$values, $styles];
        }
    }

    /**
     * 8 to 24 characters of [a-zA-Z0-9]: the length from $length (or the
     * next number), then 8 characters from each next number, in base 62.
     */
    private static function string(Rng $rng, ?int $length = null): string
    {
        $length = 8 + ($length ?? $rng->below53()) % 17;
        $string = '';
        while (strlen($string) < $length) {
            $u = $rng->below53();
            for ($i = 0; $i < 8; $i++) {
                $string .= self::ALPHABET[$u % 62];
                $u = intdiv($u, 62);
            }
        }
        return substr($string, 0, $length);
    }
}
