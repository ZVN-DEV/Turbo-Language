# Native string semantics: Unicode 17.0.0

JIT and native AOT share `turbo_unicode.h`, an allocation-neutral engine. The
data version is fixed, independent of Rust compiler upgrades and OS locale.
There is no download or generator invocation during a Cargo or AOT build.

Supported strings are valid, NUL-free UTF-8. `upper` and `lower` implement full
default, locale-independent Unicode case conversion, including expansions and
contextual Final_Sigma. They do not implement case folding, normalization or
locale tailoring. `trim` uses the Unicode White_Space property. Empty-separator
`split` returns Unicode scalar values with an empty string at each end (even
empty input returns two empty strings). Nonempty separators remain literal.
`char_at` indexes Unicode scalars and reports scalar counts in out-of-bounds
diagnostics; it returns the complete UTF-8 encoding, including supplementary
characters and combining marks as individual scalar values.
`len` continues to count UTF-8 bytes, not UTF-16 units or grapheme clusters.
Malformed UTF-8 passed to these operations is a runtime error in both
native modes; the C-string ABI cannot represent embedded NUL.

The engine sizes output with checked arithmetic before the caller allocates
through its existing ARC/arena adapter, then fills that exact-size buffer. It
does not allocate or free memory internally. UTF-8 decoding is bounded by the
supplied byte span. Scalar table lookups use binary search; ASCII case/trim
have direct fast paths. Final_Sigma tests original-input Cased/Case_Ignorable
properties, skipping ignorable characters before considering casedness,
including their intersection (e.g. U+0345).

## Sources and regeneration

Source freeze: 2026-10-31. The complete upstream data files are checked in under
`17.0.0/`, from `https://www.unicode.org/Public/17.0.0/ucd/`:
UnicodeData.txt, SpecialCasing.txt, DerivedCoreProperties.txt, PropList.txt and
ReadMe.txt. `LICENSE.txt` is the Unicode License V3 from
`https://www.unicode.org/license.txt`. SHA-256 digests of all six inputs are
fixed in `generate.py`; it refuses changed source bytes. Data and generated
tables are distributed under that license. The engine itself is project code.

Normative algorithm: Unicode 17.0.0 §3.13 and Table 3-17:
<https://www.unicode.org/versions/Unicode17.0.0/core-spec/chapter-3/>.
Only the non-language-conditioned Final_Sigma rule is applied from the
conditional SpecialCasing section. Unknown default conditions fail generation.

From this directory, with Python 3 and no third-party modules:

```sh
python3 generate.py
python3 generate.py --check
python3 audit.py
```

`audit.py` independently parses the source data (not generated tables) and
checks every non-NUL Unicode scalar's upper/lower/trim behavior and contexts
around Sigma. This bounded exhaustive scalar/context audit plus native
regressions is not a proof for every possible string, locale or backend. WASM
is not included in this native contract.
