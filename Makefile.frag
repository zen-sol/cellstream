# The Binding is a cargo cdylib (config.m4): cargo always runs, and rebuilds
# only what changed. PHP and PHP_CONFIG tell ext-php-rs which PHP to build for;
# top_srcdir, because the fragment rewrites $(srcdir); + shares the jobserver.
.PHONY: cellstream-cargo
cellstream-cargo:

modules/cellstream.so: cellstream-cargo
	+cd $(top_srcdir) && PHP="$(PHP_EXECUTABLE)" PHP_CONFIG="$(PHP_CONFIG)" "$(CARGO)" build --release --locked -p cellstream-php
	@mkdir -p modules
	@# macOS names the cdylib .dylib, PHP loads it as cellstream.so.
	if test -f $(top_srcdir)/target/release/libcellstream_php.so; then cp $(top_srcdir)/target/release/libcellstream_php.so $@; else cp $(top_srcdir)/target/release/libcellstream_php.dylib $@; fi
