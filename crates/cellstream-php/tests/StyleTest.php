<?php

declare(strict_types=1);

namespace CellStream\Tests;

use CellStream\Border;
use CellStream\Borders;
use CellStream\BorderStyle;
use CellStream\Diagonal;
use CellStream\DiagonalDirection;
use CellStream\Font;
use CellStream\HAlign;
use CellStream\Script;
use CellStream\Style;
use CellStream\Underline;
use CellStream\VAlign;
use PHPUnit\Framework\Attributes\DataProvider;
use PHPUnit\Framework\TestCase;

final class StyleTest extends TestCase
{
    public function testABorderKeepsAnyColorWithoutValidatingIt(): void
    {
        // Spec §7.3: the Core checks a Style at the first addRow that uses it.
        $border = new Border(BorderStyle::Thin);
        self::assertSame(BorderStyle::Thin, $border->style);
        self::assertNull($border->color);

        self::assertSame('not a color', (new Border(BorderStyle::Double, 'not a color'))->color);
    }

    public function testWithChangesOnlyTheNamedPropertiesOfANewBorder(): void
    {
        $border = new Border(BorderStyle::Thin, '#FF0000');

        $thick = $border->with(style: BorderStyle::Thick);
        $blue = $border->with(color: '#0000FF');

        self::assertNotSame($border, $thick);
        self::assertSame([BorderStyle::Thick, '#FF0000'], [$thick->style, $thick->color]);
        self::assertSame([BorderStyle::Thin, '#0000FF'], [$blue->style, $blue->color]);
        self::assertSame([BorderStyle::Thin, '#FF0000'], [$border->style, $border->color]);
        $same = $border->with();
        self::assertSame([BorderStyle::Thin, '#FF0000'], [$same->style, $same->color]);
    }

    public function testWithoutSetsAPropertyOfANewBorderBackToNull(): void
    {
        $border = new Border(BorderStyle::Thin, '#FF0000');

        $plain = $border->without('color');

        self::assertSame([BorderStyle::Thin, null], [$plain->style, $plain->color]);
        self::assertSame([BorderStyle::Thin, '#FF0000'], [$border->style, $border->color]);
    }

    public function testWithoutRefusesTheStyleOfABorder(): void
    {
        // Spec §7.2: a Border always has a line, so without() cannot remove it.
        $this->expectException(\ValueError::class);
        $this->expectExceptionMessage('CellStream\Border::$style cannot be null');

        (new Border(BorderStyle::Thin, '#FF0000'))->without('color', 'style');
    }

    public function testWithoutSetsThePropertiesOfANewFontBackToNull(): void
    {
        $values = ['name' => 'Arial', 'size' => 10.0, 'bold' => true, 'italic' => false,
            'underline' => Underline::Single, 'strikethrough' => false, 'color' => '#00FF00',
            'script' => Script::Superscript];
        $font = new Font(...$values);

        foreach (array_keys($values) as $name) {
            self::assertSame([...$values, $name => null], self::font($font->without($name)));
        }
        self::assertSame(
            [...$values, 'name' => null, 'color' => null],
            self::font($font->without('color', 'name', 'color')),
        );
        self::assertSame($values, self::font($font->without()));
        self::assertSame($values, self::font($font));
    }

    public function testWithoutRemovesABorderAndTheDiagonal(): void
    {
        $thin = new Border(BorderStyle::Thin);
        $values = ['top' => $thin, 'right' => $thin, 'bottom' => $thin, 'left' => $thin,
            'diagonal' => new Diagonal(DiagonalDirection::Up, $thin)];
        $borders = new Borders(...$values);

        foreach (array_keys($values) as $name) {
            $copy = $borders->without($name);
            self::assertSame([...$values, $name => null], [
                'top' => $copy->top, 'right' => $copy->right, 'bottom' => $copy->bottom,
                'left' => $copy->left, 'diagonal' => $copy->diagonal,
            ]);
        }
        self::assertSame($thin, $borders->top);
    }

    public function testWithoutSetsThePropertiesOfANewStyleBackToNull(): void
    {
        $values = array_combine(self::STYLE, [
            new Font(bold: true), '#FFFF00', new Borders(), HAlign::Left, VAlign::Top, true, false,
            45, false, true, false, '0%', 3,
        ]);
        $style = new Style(...$values);

        foreach (self::STYLE as $name) {
            self::assertSame([...$values, $name => null], self::style($style->without($name)));
        }
        self::assertSame(
            array_fill_keys(self::STYLE, null),
            self::style($style->without(...self::STYLE)),
        );
        self::assertSame($values, self::style($style));
    }

    /** @return iterable<string, array{Style|Font|Borders|Border, string, string}> */
    public static function unknownProperties(): iterable
    {
        yield 'Style' => [new Style(), 'halign', 'CellStream\Style has no property "halign"'];
        yield 'Font' => [new Font(), 'colour', 'CellStream\Font has no property "colour"'];
        yield 'Borders' => [new Borders(), '', 'CellStream\Borders has no property ""'];
        yield 'Border' => [new Border(BorderStyle::Thin), 'width', 'CellStream\Border has no property "width"'];
    }

    #[DataProvider('unknownProperties')]
    public function testWithoutRefusesAnUnknownName(
        Style|Font|Borders|Border $object,
        string $name,
        string $message,
    ): void {
        $this->expectException(\ValueError::class);
        $this->expectExceptionMessage($message);

        $object->without($name);
    }

    /** @return iterable<string, array{Style|Font|Borders|Border}> */
    public static function objectsWithWithout(): iterable
    {
        yield 'Style' => [new Style(fill: '#FFFF00')];
        yield 'Font' => [new Font(color: '#FF0000')];
        yield 'Borders' => [new Borders(top: new Border(BorderStyle::Thin))];
        yield 'Border' => [new Border(BorderStyle::Thin, '#FF0000')];
    }

    #[DataProvider('objectsWithWithout')]
    public function testWithoutRefusesArgumentsByNameAsAVariadicFunctionOfPhpDoes(
        Style|Font|Borders|Border $object,
    ): void {
        // As array_merge(a: [1]) says it.
        $message = $object::class . '::without() does not accept unknown named parameters';

        // The last has an argument by position too, a name with() takes.
        foreach ([['property' => 'color'], ['color' => 'color'], ['color', 'color' => 'color']] as $arguments) {
            try {
                $object->without(...$arguments);
                self::fail('without() takes an argument by name');
            } catch (\ArgumentCountError $error) {
                self::assertSame($message, $error->getMessage());
            }
        }
    }

    public function testAFontIsAllNullByDefault(): void
    {
        self::assertSame(
            ['name' => null, 'size' => null, 'bold' => null, 'italic' => null,
                'underline' => null, 'strikethrough' => null, 'color' => null, 'script' => null],
            self::font(new Font()),
        );
    }

    public function testAFontKeepsItsValuesWithoutValidatingThem(): void
    {
        $font = new Font(
            name: '',
            size: -1.5,
            bold: false,
            italic: true,
            underline: Underline::Double,
            strikethrough: true,
            color: 'red',
            script: Script::Subscript,
        );

        self::assertSame(
            ['name' => '', 'size' => -1.5, 'bold' => false, 'italic' => true,
                'underline' => Underline::Double, 'strikethrough' => true, 'color' => 'red',
                'script' => Script::Subscript],
            self::font($font),
        );
    }

    public function testTheSizeOfAFontTakesAnInt(): void
    {
        // A PHP float parameter takes an int even with strict_types.
        self::assertSame(11.0, (new Font(size: 11))->size);
    }

    public function testWithChangesOnlyTheNamedPropertiesOfANewFont(): void
    {
        $font = new Font(name: 'Arial', size: 10.0, underline: Underline::Single);

        $bold = $font->with(bold: true, size: 12.0);

        self::assertSame(
            ['name' => 'Arial', 'size' => 12.0, 'bold' => true, 'italic' => null,
                'underline' => Underline::Single, 'strikethrough' => null, 'color' => null, 'script' => null],
            self::font($bold),
        );
        self::assertSame(
            ['name' => 'Arial', 'size' => 10.0, 'bold' => null, 'italic' => null,
                'underline' => Underline::Single, 'strikethrough' => null, 'color' => null, 'script' => null],
            self::font($font),
        );
        self::assertSame(
            ['name' => 'Calibri', 'size' => 10.0, 'bold' => null, 'italic' => false,
                'underline' => Underline::Double, 'strikethrough' => false, 'color' => '#00FF00',
                'script' => Script::Subscript],
            self::font($font->with(
                name: 'Calibri',
                italic: false,
                underline: Underline::Double,
                strikethrough: false,
                color: '#00FF00',
                script: Script::Subscript,
            )),
        );
    }

    public function testBordersKeepTheBordersPassedIn(): void
    {
        $thin = new Border(BorderStyle::Thin);
        $thick = new Border(BorderStyle::Thick, '#000000');

        $borders = new Borders(top: $thin, left: $thick);

        self::assertSame($thin, $borders->top);
        self::assertNull($borders->right);
        self::assertNull($borders->bottom);
        self::assertSame($thick, $borders->left);
        self::assertSame($borders->top, $borders->top);
    }

    public function testABorderOfBordersMustBeABorder(): void
    {
        $this->expectException(\TypeError::class);

        // @phpstan-ignore argument.type
        new Borders(top: new Font());
    }

    public function testAllGivesTheSameBorderOnEachSide(): void
    {
        $borders = Borders::all(BorderStyle::Dotted, '#123456');

        foreach ([$borders->top, $borders->right, $borders->bottom, $borders->left] as $border) {
            self::assertSame([BorderStyle::Dotted, '#123456'], [$border?->style, $border?->color]);
        }
        self::assertNull(Borders::all(BorderStyle::Hair)->top?->color);
        self::assertNull($borders->diagonal);
    }

    public function testADiagonalKeepsItsBorderAndWithChangesACopy(): void
    {
        $thin = new Border(BorderStyle::Thin);
        $thick = new Border(BorderStyle::Thick);
        $diagonal = new Diagonal(DiagonalDirection::Up, $thin);

        self::assertSame($diagonal, (new Borders(diagonal: $diagonal))->diagonal);
        $down = $diagonal->with(direction: DiagonalDirection::Down);
        self::assertSame([DiagonalDirection::Down, $thin], [$down->direction, $down->border]);
        $other = $diagonal->with(border: $thick);
        self::assertSame([DiagonalDirection::Up, $thick], [$other->direction, $other->border]);
        self::assertSame([DiagonalDirection::Up, $thin], [$diagonal->direction, $diagonal->border]);
    }

    public function testAStyleIsAllNullByDefault(): void
    {
        self::assertSame(array_fill_keys(self::STYLE, null), self::style(new Style()));
    }

    public function testAStyleKeepsItsValuesWithoutValidatingThem(): void
    {
        $font = new Font(bold: true);
        $borders = Borders::all(BorderStyle::Thin);

        $style = new Style(
            font: $font,
            fill: 'yellow',
            borders: $borders,
            hAlign: HAlign::CenterContinuous,
            vAlign: VAlign::Distributed,
            wrapText: true,
            shrinkToFit: false,
            rotation: 999,
            verticalText: true,
            locked: false,
            hidden: true,
            numberFormat: '0.00 "not closed',
            indent: 999,
        );

        self::assertSame(array_combine(self::STYLE, [
            $font, 'yellow', $borders, HAlign::CenterContinuous, VAlign::Distributed,
            true, false, 999, true, false, true, '0.00 "not closed', 999,
        ]), self::style($style));
    }

    public function testWithChangesOnlyTheNamedPropertiesOfANewStyle(): void
    {
        $font = new Font(italic: true);
        $style = new Style(font: $font, rotation: -90, numberFormat: '0%', indent: 3);
        $bold = new Font(bold: true);
        $borders = new Borders();

        $changed = $style->with(
            font: $bold,
            fill: '#FFFF00',
            borders: $borders,
            hAlign: HAlign::Left,
            vAlign: VAlign::Top,
            wrapText: false,
            shrinkToFit: true,
            verticalText: false,
            locked: true,
            hidden: false,
        );

        self::assertSame(array_combine(self::STYLE, [
            $bold, '#FFFF00', $borders, HAlign::Left, VAlign::Top,
            false, true, -90, false, true, false, '0%', 3,
        ]), self::style($changed));
        self::assertSame(array_combine(self::STYLE, [
            $font, null, null, null, null, null, null, -90, null, null, null, '0%', 3,
        ]), self::style($style));
        self::assertSame(array_combine(self::STYLE, [
            $font, null, null, null, null, null, null, 45, null, null, null, 'General', 1,
        ]), self::style($style->with(rotation: 45, numberFormat: 'General', indent: 1)));
    }

    private const STYLE = [
        'font', 'fill', 'borders', 'hAlign', 'vAlign', 'wrapText', 'shrinkToFit',
        'rotation', 'verticalText', 'locked', 'hidden', 'numberFormat', 'indent',
    ];

    /** @return array<string, mixed> */
    private static function style(Style $s): array
    {
        return array_combine(self::STYLE, [
            $s->font, $s->fill, $s->borders, $s->hAlign, $s->vAlign, $s->wrapText, $s->shrinkToFit,
            $s->rotation, $s->verticalText, $s->locked, $s->hidden, $s->numberFormat, $s->indent,
        ]);
    }

    /** @return array<string, mixed> */
    private static function font(Font $f): array
    {
        return [
            'name' => $f->name, 'size' => $f->size, 'bold' => $f->bold, 'italic' => $f->italic,
            'underline' => $f->underline, 'strikethrough' => $f->strikethrough, 'color' => $f->color,
            'script' => $f->script,
        ];
    }
}
