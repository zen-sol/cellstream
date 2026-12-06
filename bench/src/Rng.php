<?php

declare(strict_types=1);

namespace CellStream\Bench;

/**
 * xorshift128+ (shifts 23, 18, 5) of §11, on the signed 64-bit integers of
 * PHP: the state is [seed, seed ^ 0x9E3779B97F4A7C15].
 */
final class Rng
{
    private int $s0;
    private int $s1;

    public function __construct(int $seed)
    {
        $this->s0 = $seed;
        // 0x9E3779B97F4A7C15 as a signed integer: the literal would be a float.
        $this->s1 = $seed ^ -0x61C8864680B583EB;
    }

    /** The next 64 bits, as a signed integer. */
    public function next(): int
    {
        $s1 = $this->s0;
        $s0 = $this->s1;
        $result = self::add($s0, $s1);
        $this->s0 = $s0;
        $s1 ^= $s1 << 23;
        $this->s1 = $s1 ^ $s0 ^ self::shiftRight($s1, 18) ^ self::shiftRight($s0, 5);
        return $result;
    }

    /** The top 53 bits of the next number: 0 to 2^53 - 1. */
    public function below53(): int
    {
        return self::shiftRight($this->next(), 11);
    }

    private static function shiftRight(int $x, int $bits): int
    {
        return ($x >> $bits) & (PHP_INT_MAX >> ($bits - 1));
    }

    /** $a + $b modulo 2^64: a plain + overflows into a float. */
    private static function add(int $a, int $b): int
    {
        $low = ($a & 0xFFFFFFFF) + ($b & 0xFFFFFFFF);
        $high = (($a >> 32) & 0xFFFFFFFF) + (($b >> 32) & 0xFFFFFFFF) + ($low >> 32);
        return (($high & 0xFFFFFFFF) << 32) | ($low & 0xFFFFFFFF);
    }
}
