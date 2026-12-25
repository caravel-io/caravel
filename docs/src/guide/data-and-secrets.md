# Data and secrets

> **Not built yet.** This chapter will change as the feature is designed.

Caravel will have a way to keep data apart from code, so that the same manifests can
configure different hosts differently, and to store secrets encrypted.

Until then, use [Luau tables](language.md) for data and [custom facts](facts.md) for
per-host differences, and read [the advice on secrets](running-safely.md#secrets).
