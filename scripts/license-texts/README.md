Standard licence texts that `gen-rust-licenses.py` uses for a crate whose source
package has no licence file of its own. `{copyright}` is filled from the crate's
`authors` in Cargo.toml. Apache-2.0.txt is the Apache License 2.0 as shipped by the
ahash crate; BSL-1.0.txt the Boost Software License 1.0 as shipped by error-code.

`upstream/<crate>-<version>/` holds licence files fetched from the upstream
repository of each crate whose package has none, by `fetch-upstream-licenses.py`
(needs network; run it when such a crate is added or updated). `SOURCE` in each
folder records the repository, the tag or branch, and the URL of every file.
The generator reads only this cache, so it works offline.
