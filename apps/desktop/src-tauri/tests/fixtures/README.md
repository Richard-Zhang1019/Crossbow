# SRS test fixtures

`srs-v5.srs` / `srs-v5.source.json` were generated with sing-box v1.14.2
(build `af6e64c3b69e6132ebaee0e1a3d24e93903f6709`) via:

```sh
sing-box rule-set compile -o srs-v5.srs srs-v5.source.json
```

The source contains a `package_name_regex` rule, which keeps the output at
RuleSetVersion5 (the current version supported by sing-box v1.14.2). This is
the smallest real fixture used to assert our validator accepts current SRS v5.
Fixture SHA-256: 68a91297ecc9a3b754b32936fdc504f49ba7f0af889be46bb17e25579525efcd.
