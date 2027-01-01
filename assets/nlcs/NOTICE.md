# NLCS tables

The files in this directory are derived from the publication of the
**Nederlandse CAD Standaard (NLCS) 5.02** by DigiGO / Stichting NLCS:
<https://github.com/nl-digigo/NLCS> (`tabellen/publicatie`), licensed under
[CC BY 4.0](https://creativecommons.org/licenses/by/4.0/).

Changes: converted to tab-separated files and reduced to the columns Open
Infra uses (objects with their per-status colours, lineweights and linetypes;
colour palette; linetypes; statuses; disciplines; main groups; the NLCS-BGT
5.0 mapping; the rows with a symbol of the NLCS-GWSW 5.0 mapping). In the
NLCS-BGT mapping "GRAS- EN KRUIDACHTINGEN" is spelled as the BGT spells it,
"GRAS- EN KRUIDACHTIGEN". Regenerate with `tools/nlcs_tables.py`.

The 128 symbol drawings in `symbols.zip` are derived from
[DigiGO NLCS 5.0.2, AutoCAD symbols](https://github.com/nl-digigo/NLCS/tree/e875fffbe6b7b9a8cbebe3ecf5eaf3fb2c01ee83/symbolen/autocad)
under the same CC BY 4.0 licence. For each positive symbol ID in `bgt.tsv` and `gwsw.tsv`,
open the named DWG in Open CAD Studio and save it as `<ID>.dxf`.
Run `python3 tools/nlcs_tables.py --symbols <DXF directory> assets/nlcs`.
The archive keeps the geometry and lettering, omitting drawing tables,
ownership handles and extended data.
