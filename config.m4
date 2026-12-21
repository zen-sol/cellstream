dnl Build from source for `pie install` (§13): phpize, configure and make
dnl run cargo, which compiles the Binding; there is no C code to compile.
PHP_ARG_ENABLE([cellstream], [whether to enable cellstream],
  [AS_HELP_STRING([--enable-cellstream], [Enable cellstream])], [yes])

if test "$PHP_CELLSTREAM" != "no"; then
  dnl The rust-version of the workspace (§13).
  CELLSTREAM_RUST_VERSION=$(sed -n 's/^rust-version = "\([[0-9.]]*\)".*/\1/p' "$srcdir/Cargo.toml")
  CELLSTREAM_HELP="cellstream needs Rust $CELLSTREAM_RUST_VERSION or later to build from source: install it with rustup (https://rustup.rs), or use a platform with a prebuilt binary (https://github.com/zen-sol/cellstream#installation)."

  AC_PATH_PROG([CARGO], [cargo], [no], [$PATH:$HOME/.cargo/bin])
  if test "$CARGO" = "no"; then
    AC_MSG_ERROR([cargo not found in PATH. $CELLSTREAM_HELP])
  fi

  AC_MSG_CHECKING([for cargo $CELLSTREAM_RUST_VERSION or later])
  dnl Run in $srcdir, so that rustup picks the toolchain of rust-toolchain.toml.
  CELLSTREAM_CARGO_VERSION=$(cd "$srcdir" && "$CARGO" --version 2>/dev/null | sed -n 's/^cargo \([[0-9.]]*\).*/\1/p')
  AC_MSG_RESULT([$CELLSTREAM_CARGO_VERSION])
  dnl The lowest of the two versions is the required one when cargo is recent enough.
  CELLSTREAM_LOWEST=$(printf '%s\n%s\n' "$CELLSTREAM_RUST_VERSION" "$CELLSTREAM_CARGO_VERSION" | sort -t. -k1,1n -k2,2n -k3,3n | head -n 1)
  if test -z "$CELLSTREAM_CARGO_VERSION" || test "$CELLSTREAM_LOWEST" != "$CELLSTREAM_RUST_VERSION"; then
    AC_MSG_ERROR([cargo ${CELLSTREAM_CARGO_VERSION:-of unknown version} is too old. $CELLSTREAM_HELP])
  fi

  PHP_SUBST([CARGO])
  PHP_SUBST([PHP_CONFIG])
  dnl make builds and installs modules/cellstream.so, with the rule of Makefile.frag.
  PHP_MODULES='modules/cellstream.so'
  dnl With no PHP_NEW_EXTENSION the default path of the fragment is empty.
  PHP_ADD_MAKEFILE_FRAGMENT([$abs_srcdir/Makefile.frag])
fi
