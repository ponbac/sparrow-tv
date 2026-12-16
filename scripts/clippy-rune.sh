#!/usr/bin/env bash
# Clock and environment access belong outside the Rune UI and its entry points.
CLIPPY_CONF_DIR="$(dirname "$(realpath "$0")")"
export CLIPPY_CONF_DIR
exec cargo clippy --no-deps "$@" -- -D warnings \
    -D unused_qualifications \
    -D missing_debug_implementations \
    -D clippy::disallowed_methods \
    -D clippy::disallowed_types \
    -D clippy::unwrap_used \
    -D clippy::expect_used \
    -D clippy::panic \
    -D clippy::todo \
    -D clippy::unimplemented \
    -D clippy::clone_on_ref_ptr \
    -D clippy::redundant_clone \
    -D clippy::large_futures \
    -D clippy::inefficient_to_string \
    -D clippy::needless_pass_by_value \
    -D clippy::manual_let_else \
    -D clippy::semicolon_if_nothing_returned \
    -D clippy::explicit_iter_loop \
    -D clippy::match_wildcard_for_single_variants \
    -D clippy::trivially_copy_pass_by_ref
