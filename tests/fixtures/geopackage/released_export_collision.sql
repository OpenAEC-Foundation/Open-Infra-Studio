-- Gemaakt door de GeoPackage-export van Open Infra 2026.49.0 (main 13082de); verzonnen gegevens, GPL-3.0-only.
-- Zie README.md, released_export_collision.sql.
PRAGMA application_id = 1196444487;
PRAGMA user_version = 10300;
BEGIN TRANSACTION;
CREATE TABLE gpkg_contents (table_name TEXT NOT NULL PRIMARY KEY, data_type TEXT NOT NULL, identifier TEXT UNIQUE, description TEXT DEFAULT '', last_change DATETIME NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')), min_x DOUBLE, min_y DOUBLE, max_x DOUBLE, max_y DOUBLE, srs_id INTEGER);
INSERT INTO "gpkg_contents" VALUES('punten','features','punten','','2026-12-01T03:11:41.083Z',104886.0,425332.0,104888.0,425334.0,28992);
INSERT INTO "gpkg_contents" VALUES('lijnen','features','lijnen','','2026-12-01T03:11:41.100Z',104885.0,425330.0,104895.0,425330.0,28992);
CREATE TABLE gpkg_geometry_columns (table_name TEXT NOT NULL, column_name TEXT NOT NULL, geometry_type_name TEXT NOT NULL, srs_id INTEGER NOT NULL, z TINYINT NOT NULL, m TINYINT NOT NULL, CONSTRAINT pk_geom_cols PRIMARY KEY (table_name, column_name));
INSERT INTO "gpkg_geometry_columns" VALUES('punten','geom','POINT',28992,1,0);
INSERT INTO "gpkg_geometry_columns" VALUES('lijnen','geom','LINESTRING',28992,1,0);
CREATE TABLE gpkg_spatial_ref_sys (srs_name TEXT NOT NULL, srs_id INTEGER PRIMARY KEY, organization TEXT NOT NULL, organization_coordsys_id INTEGER NOT NULL, definition TEXT NOT NULL, description TEXT);
INSERT INTO "gpkg_spatial_ref_sys" VALUES('Undefined cartesian SRS',-1,'NONE',-1,'undefined',NULL);
INSERT INTO "gpkg_spatial_ref_sys" VALUES('Undefined geographic SRS',0,'NONE',0,'undefined',NULL);
INSERT INTO "gpkg_spatial_ref_sys" VALUES('WGS 84 geodetic',4326,'EPSG',4326,'GEOGCS["WGS 84",DATUM["WGS_1984",SPHEROID["WGS 84",6378137,298.257223563]],PRIMEM["Greenwich",0],UNIT["degree",0.0174532925199433]]',NULL);
INSERT INTO "gpkg_spatial_ref_sys" VALUES('Amersfoort / RD New',28992,'EPSG',28992,'undefined','definition by EPSG code');
CREATE TABLE "lijnen" (fid INTEGER PRIMARY KEY AUTOINCREMENT, geom LINESTRING, "bron" TEXT, "cad_handle" TEXT, "cad_type" TEXT, "laag" TEXT);
INSERT INTO "lijnen" VALUES(1,X'475000014071000001EA0300000200000000000000509BF94000000000C8F51941000000000000000000000000F09BF94000000000C8F519410000000000000000','BGT','34','lijn','MIJN-LAAG');
CREATE TABLE "punten" (fid INTEGER PRIMARY KEY AUTOINCREMENT, geom POINT, "cad_type" TEXT, "cad_handle" TEXT, "laag" TEXT, "put" TEXT);
INSERT INTO "punten" VALUES(1,X'475000014071000001E903000000000000609BF94000000000D0F51941000000000000E03F','inspection','32','MIJN-LAAG','P-12');
INSERT INTO "punten" VALUES(2,X'475000014071000001E903000000000000809BF94000000000D8F519410000000000000000',NULL,'33','MIJN-LAAG',NULL);
DELETE FROM "sqlite_sequence";
INSERT INTO "sqlite_sequence" VALUES('punten',2);
INSERT INTO "sqlite_sequence" VALUES('lijnen',1);
COMMIT;
