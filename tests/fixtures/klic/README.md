# Vaste KLIC-testinvoer

Deze kleine levering is zelfgemaakt: de netbeheerders, codes, leidingen,
plaatsen en het meldnummer zijn verzonnen. Bron: OpenAEC Foundation, Open
Infra Studio, 2026. Licentie: GPL-3.0-only, zoals [LICENSE](../../../LICENSE).

`GI_gebiedsinformatielevering_99G0000001_1_V2.xml` volgt de opbouw van IMKL
2.0.0 (`http://www.geostandaarden.nl/imkl/wibon`), op één soort na die met opzet
niet bestaat: de `Zoemkast`. `tests/it/klic_delivery.rs` leest haar in en
kijkt wat er in de tekening komt en wat de melding noemt.

| Object | Waarvoor |
|---|---|
| `KL9999.waterleiding` | tracé in twee delen, buiten gebruik, met een eigen diepte |
| `GM9998.rioolleiding` | netbeheerder met een andere code dan KL, geprojecteerd |
| `KL9999.weesleiding` | een `Overig` op een weesnet |
| `KL9999.kabelgoot` | een `Duct` |
| `KL9999.kabel_zonder_trace` | verwijst naar een tracé dat niet in de levering staat |
| `KL9999.waterleiding_in_graden` | plaats in graden in plaats van in RD |
| `KL9999.zoemkast_1` en `_2` | een soort die geen programma kent |
| `SYNTHETIC Zwijger` | een netbeheerder die niets leverde |
