<?php

declare(strict_types=1);

namespace CellStream\Tests;

/** A write filter of PHP that passes the data on and adds `!` at each flush of closing. */
final class TailFilter extends \php_user_filter
{
    /**
     * @param resource $in
     * @param resource $out
     * @param int $consumed
     */
    public function filter($in, $out, &$consumed, bool $closing): int
    {
        while ($bucket = stream_bucket_make_writeable($in)) {
            \assert(\is_int($bucket->datalen));
            $consumed += $bucket->datalen;
            stream_bucket_append($out, $bucket);
        }
        if ($closing) {
            \assert(\is_resource($this->stream));
            stream_bucket_append($out, stream_bucket_new($this->stream, '!'));
        }

        return PSFS_PASS_ON;
    }
}
