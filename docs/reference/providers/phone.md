# `phone` Provider

`phone` exposes `4` total tools, `4` curated and `0` raw inventory passthrough.

## Curated tools

- `phone.call.run` [stable] Make one approved business call and save its encrypted transcript
- `phone.call.update` [stable] Queue an approved caller instruction for a connected call without redialing
- `phone.doctor` [stable] Check local phone configuration without contacting a provider
- `phone.transcripts.list` [stable] List local encrypted call records without decrypting them

## Raw surfaces

- `phone.cli.read`
- `phone.cli.write`

`phone` also ships `0` more raw command projections. The complete structured surface lives in [catalog.json](../catalog.json) and the deployed reference explorer.
