# cellstream/stubs

The PHP stubs of the [cellstream](https://github.com/zen-sol/cellstream) extension, which reads and writes csv, xls, xlsx and ods in streaming: its classes, methods and types, with their documentation, for IDEs and PHPStan. The code of the extension is not here: install it with `pie install cellstream/cellstream`.

```sh
composer require --dev cellstream/stubs
```

The version of the stubs is the version of the extension they describe: require the one you use.

**IDEs** that index `vendor/`, such as PhpStorm, need nothing else.

**PHPStan** needs the file in its configuration, under `scanFiles` and not `stubFiles`:

```neon
parameters:
    scanFiles:
        - vendor/cellstream/stubs/cellstream.stub.php
```

Never include the file in a program: it declares the classes the extension already has, so the package has no autoload.

This repository is generated at each release of cellstream: issues and changes go to [zen-sol/cellstream](https://github.com/zen-sol/cellstream).

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or [MIT license](LICENSE-MIT), at your option.
