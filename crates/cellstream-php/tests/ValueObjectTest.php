<?php

declare(strict_types=1);

namespace CellStream\Tests;

use CellStream\ArrayKind;
use CellStream\Border;
use CellStream\BorderStyle;
use CellStream\Cell;
use CellStream\DocumentProperties;
use CellStream\ErrorValue;
use CellStream\Font;
use CellStream\RichText;
use CellStream\Style;
use CellStream\TextRun;
use PHPUnit\Framework\TestCase;

final class ValueObjectTest extends TestCase
{
    public function testACellKeepsWhatItIsGivenAndHasAFormulaWhenOneIsGiven(): void
    {
        // Spec §7.3: the Writer checks the value when it writes it.
        $date = new \DateTimeImmutable();
        $style = new Style(fill: '#FF0000');
        $empty = new Cell();
        $cell = new Cell($date, '=A1', $style);

        self::assertSame([null, null, false, null], [$empty->value, $empty->formula, $empty->hasFormula, $empty->style]);
        self::assertSame([$date, '=A1', true, $style], [$cell->value, $cell->formula, $cell->hasFormula, $cell->style]);
        self::assertSame([1, 2], (new Cell([1, 2]))->value);
    }

    public function testACellKeepsTheKindAndTheRangeOfAnArrayFormula(): void
    {
        // Spec §5.2, §7.3: the Writer checks them when it writes them.
        $formula = new Cell(1, '=A1');
        $array = new Cell(1, '=SORT(A1:A3)', arrayKind: ArrayKind::Dynamic, arrayRange: "\xe9");

        self::assertSame([null, null], [$formula->arrayKind, $formula->arrayRange]);
        self::assertSame([ArrayKind::Dynamic, "\xe9"], [$array->arrayKind, $array->arrayRange]);
    }

    public function testARichTextKeepsItsRunsWithoutValidatingThem(): void
    {
        // Spec §5.1, §7.2 (#827 11.9b): the Writer checks them when it writes them.
        $font = new Font(bold: true);
        $run = new TextRun("\xe9", $font);
        $plain = new TextRun(text: 'plain');
        $text = 'Total ';
        // @phpstan-ignore argument.type
        $rich = new RichText([3 => &$text, 'a' => $run, 5 => 1]);
        $text = 'changed';

        self::assertSame(['Total ', $run, 1], $rich->runs);
        self::assertSame(["\xe9", $font, 'plain', null], [$run->text, $run->font, $plain->text, $plain->font]);
        self::assertSame([], (new RichText([]))->runs);
    }

    public function testACellHasTheRichTextItIsGiven(): void
    {
        $rich = new RichText(['a']);
        $cell = new Cell($rich);

        self::assertSame([$rich, $rich], [$cell->value, $cell->richText]);
        self::assertNull((new Cell('a'))->richText);
    }

    public function testAnErrorValueKeepsAnyCodeWithoutValidatingIt(): void
    {
        // Spec §7.3: the Core checks the code when it writes it.
        self::assertSame('#DIV/0!', (new ErrorValue('#DIV/0!'))->code);
        self::assertSame('not an error', (new ErrorValue('not an error'))->code);
    }

    public function testTheStringsOfTheValueObjectsKeepTheirBytesEvenIfNotUtf8(): void
    {
        // Spec §7.1 (7.16 R9, user decision): the check is when an object is used.
        $font = new Font(name: "\xe9", color: "\xe9");
        $border = new Border(BorderStyle::Thin, "\xe9");
        $style = new Style(font: $font, fill: "\xe9", numberFormat: "\xe9");

        self::assertSame("\xe9", (new ErrorValue("\xe9"))->code);
        self::assertSame("\xe9", (new Cell(1, "\xe9"))->formula);
        self::assertSame(["\xe9", "\xe9", "\xe9", "\xe9", "\xe9"], [
            $font->name, $font->color, $border->color, $style->fill, $style->numberFormat,
        ]);
    }

    public function testDocumentPropertiesAreAllNullByDefault(): void
    {
        self::assertSame([
            'title' => null, 'subject' => null, 'author' => null, 'keywords' => null,
            'description' => null, 'lastModifiedBy' => null, 'created' => null, 'modified' => null,
            'category' => null, 'manager' => null, 'company' => null, 'status' => null, 'custom' => [],
        ], self::properties(new DocumentProperties()));
    }

    public function testDocumentPropertiesKeepTheStringsWithoutValidatingThem(): void
    {
        // Spec §5.6: the empty string counts as set; the Writer checks the length.
        $properties = new DocumentProperties(
            title: 'Budget',
            subject: '',
            author: 'Ada',
            keywords: 'a, b',
            description: str_repeat('x', 40_000),
            lastModifiedBy: "\u{0}",
        );

        self::assertSame([
            'title' => 'Budget', 'subject' => '', 'author' => 'Ada', 'keywords' => 'a, b',
            'description' => str_repeat('x', 40_000), 'lastModifiedBy' => "\u{0}",
            'created' => null, 'modified' => null,
            'category' => null, 'manager' => null, 'company' => null, 'status' => null, 'custom' => [],
        ], self::properties($properties));
    }

    public function testTheDatesAreTheObjectsPassedIn(): void
    {
        $created = new \DateTime('2026-01-02 03:04:05.678', new \DateTimeZone('Europe/Rome'));
        $modified = new \DateTimeImmutable('0001-01-01T00:00:00Z');

        $properties = new DocumentProperties(created: $created, modified: $modified);
        unset($modified);

        self::assertSame($created, $properties->created);
        self::assertSame($properties->modified, $properties->modified);
        self::assertSame('0001-01-01', $properties->modified?->format('Y-m-d'));
    }

    public function testADateMustBeADateTimeInterface(): void
    {
        $this->expectException(\TypeError::class);

        // @phpstan-ignore argument.type
        new DocumentProperties(created: new \stdClass());
    }

    public function testTheCustomPropertiesAreTheArrayPassedInCopiedAsInPhp(): void
    {
        // Spec §7.2 (Q7): pure data, not even the types are checked.
        $custom = ['Client' => 'Rossi', 'Empty' => null, "\xe9" => new \stdClass()];
        // @phpstan-ignore argument.type
        $properties = new DocumentProperties(custom: $custom);
        $expected = $custom;
        $custom['Client'] = 'Bianchi';
        $read = $properties->custom;
        $read['Client'] = 'Verdi';

        self::assertSame($expected, $properties->custom);
    }

    /** @return array<string, mixed> */
    private static function properties(DocumentProperties $p): array
    {
        return [
            'title' => $p->title, 'subject' => $p->subject, 'author' => $p->author,
            'keywords' => $p->keywords, 'description' => $p->description,
            'lastModifiedBy' => $p->lastModifiedBy, 'created' => $p->created, 'modified' => $p->modified,
            'category' => $p->category, 'manager' => $p->manager, 'company' => $p->company,
            'status' => $p->status, 'custom' => $p->custom,
        ];
    }
}
