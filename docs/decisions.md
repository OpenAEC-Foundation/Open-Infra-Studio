# What we are building, and in what order

Decisions by the owner of Open Infra Studio, 2026-12-05 to 2026-12-15. They
carry out the [vision](../vision.md). Only the owner changes them. Where a
plan, a summary or older documentation says something else, this holds.

## The first goal

Every public data source in the world works in every function as soon as
somebody fills in one form. No code per source, country or supplier. A
technique no source used before gets code once, and every later source uses
it. Around it comes one GIS tab, the same in every country.

"Every function" means every function that can use that kind of thing: a tree
counts in quantities and stands in a section, it has no place in a sewer
calculation. What a function does never depends on which source a thing came
from. The source always stays readable, to credit it, to trace a value and to
report a change back to the register it came from, as BGT mutation does.

## Decisions

1. **The thing is the truth.** The project knows the tree, the pipe, the
   parcel. Plan, section, quantities and IFC show it. The drawing stays an
   ordinary DWG that AutoCAD opens and edits; what comes back changed is
   recognised, and the designer is asked when the intention is unclear.
   Issued work never changes by itself.
2. **One project, everyone their own part.** A colleague hears what changed
   and chooses when to take it over. It works offline over a shared folder.
   Live editing must be possible later without rebuilding.
3. **A source is a form, and a new kind of thing is a form too.** Code is for
   what many sources or kinds share: a technique, a way to draw a shape, a
   trade calculation. Each is written once. The project team fills in sources
   and kinds; a user keeps own connections and files.
4. **One DWG is enough by itself.** A project folder appears only with more
   drawings or people.
5. **Agents fill in and check the forms.** A field has a meaning only with the
   supplier's own words for it and a sample that agrees, checked by an agent
   that did not fill it in. Without proof it stays unknown. Never a guess.
   Where the supplier is silent, a measurement against another source may prove
   it, once a second agent repeats it and the check recomputes it; the drawing
   then says "measured", never "stated by the supplier".
6. **"Existing" needs proof too.** A form says an object exists only when the
   supplier's words prove it for these objects. Otherwise its status is "not
   stated": the object says so, the quantities count it so, and it is drawn on
   the ordinary layer, where existing objects are. That a source holds an object
   does not prove that it stands there.
7. **Every object can say where it lies**: on the ground, under it, over it, or
   not stated. A form says so only on the supplier's own words; a number that
   merely orders objects over each other is kept beside it as given. Not stated
   never passes for ground: the object says so, and a section, 3D and IFC, which
   show it at ground height, count it in their message. Under ground is drawn
   dashed on a layer of its own that can be switched off, with the word in its
   label, and the quantities count under and over apart, with the total. An
   object that is not on the ground and has no known depth or height stays out
   of a section, 3D and IFC, and the message says how many. Cables, pipes and
   other kinds that normally lie under ground keep their ordinary layer. NLCS
   has no name for this: `_ONDER` behind its own layer name is our extension,
   and our NLCS check says so.
8. **Narrow first, then broad**, behind a switch until it is better than what
   it replaces. Every release keeps working and nobody loses work.

Also settled: no country setting, the project's location decides what is
offered; the language follows Open CAD Studio; Dutch work processes (KLIC,
BGT mutation, NLCS check) keep their own place and nothing Dutch gets worse;
sources with a free key are included, always-paid ones are not, unclear or
non-commercial terms are shown with a warning; plain sources stay, marked,
below the well-prepared ones; databases come with editing and analysis, after
the first two steps.

## Order, and when a step is done

| Step | Done when |
|---|---|
| 1. Foundation, with trees in Lyon, buildings in New York and sewers in Christchurch, each entered through the form | The three are right in plan, section, quantities and IFC after saving and reopening; things survive a round trip through AutoCAD; with 100,000 things on an office PC the drawing opens within 10 seconds, and within half a second after one tree is made taller its label and section are right, and after one is removed the count is |
| 2. Every source, and the new GIS tab | Somebody outside the team adds ten sources of their own choice, from at least five countries, on a build that does not change, and what they bring is right in every function that can use it: drawing, terrain, section, quantities, export; BGT, BRK, AHN and GWSW are forms |
| 3. One street, completely done: survey, road, sewer, cables, trees, earthworks, quantities, drawings | A designer who knows both prefers making a real street here over Civil 3D, measured on the same street |
| 4. Everything Civil 3D does, worldwide | An office can move over without missing a function |
| 5. Everyone in one project: alternatives, specialists down to the reinforcement, what was really built | A whole team works in one project and nothing is entered twice |
| 6. What nobody can do yet | Never: a direction, not a step to finish |

From step 1 on, always: real designers try it, calculations are checked
against standards and known results, speed is measured on one fixed large
project, every release works.

## How we report

A step, or a part of one, is done when its proof above is there. Until then
say what does not work yet.
