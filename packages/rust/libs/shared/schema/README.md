# Bloomery schema

Shared configuration catalog, specification policy types, and portable source
diagnostics. The crate validates configuration values without repository reads
or model loading. `bloomery-config-model` combines the catalog with
health constraints from `bloomery-policy-model`. The workspace context in
`bloomery-model` re-exports the shared interfaces.
