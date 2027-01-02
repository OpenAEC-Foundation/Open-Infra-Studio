use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::path::{Path, PathBuf};

use super::riool::{Materiaal, Net, Stelsel};
use crate::gis::site::Metric;
use crate::gis::crs::XY;
use crate::lang::tr;
use crate::output;

pub const FILES: [&str; 10] = ["Knooppunt", "Verbinding", "Profiel", "Kunstwerk", "Oppervlak", "Debiet", "Verloop", "Nwrw", "ItObject", "Meta"];

pub const KNOOPPUNT: &str = "UNI_IDE;RST_IDE;PUT_IDE;KNP_XCO;KNP_YCO;CMP_IDE;MVD_NIV;MVD_SCH;WOS_OPP;KNP_MAT;KNP_VRM;KNP_BOK;KNP_BRE;KNP_LEN;KNP_TYP;INI_NIV;STA_OBJ;AAN_MVD;ITO_IDE;ALG_TOE";
pub const VERBINDING: &str = "UNI_IDE;KN1_IDE;KN2_IDE;VRB_TYP;LEI_IDE;BOB_KN1;BOB_KN2;STR_RCH;VRB_LEN;INZ_TYP;ITO_IDE;PRO_IDE;STA_OBJ;AAN_BB1;AAN_BB2;AAN_PRO;INI_NIV;ALG_TOE";
pub const PROFIEL: &str = "PRO_IDE;PRO_MAT;PRO_VRM;PRO_BRE;PRO_HGT;TAB_BRE;TAB_HGT;ALG_TOE";
const KUNSTWERK: &str = "UNI_IDE;KWK_TYP;BWS_NIV;PRO_BOK;DRL_COE;DRL_CAP;OVS_BRE;OVS_NIV;OVS_VOH;OVS_COE;PMP_CAP;PMP_AN1;PMP_AF1;PMP_AN2;PMP_AF2;QDH_NIV;QDH_DEB;AAN_OVN;AAN_OVB;AAN_CAP;AAN_ANS;AAN_AFS;ALG_TOE";
const OPPERVLAK: &str = "UNI_IDE;NSL_STA;AFV_DEF;AFV_IDE;AFV_OPP;ALG_TOE";
const DEBIET: &str = "UNI_IDE;DEB_TYP;VER_IDE;AVV_ENH;AFV_OPP;ALG_TOE";
const VERLOOP: &str = "VER_IDE;VER_TYP;VER_DAG;VER_VOL;U00_DAG;U01_DAG;U02_DAG;U03_DAG;U04_DAG;U05_DAG;U06_DAG;U07_DAG;U08_DAG;U09_DAG;U10_DAG;U11_DAG;U12_DAG;U13_DAG;U14_DAG;U15_DAG;U16_DAG;U17_DAG;U18_DAG;U19_DAG;U20_DAG;U21_DAG;U22_DAG;U23_DAG;ALG_TOE";
const NWRW: &str = "AFV_IDE;AFV_BRG;AFV_IFX;AFV_IFN;AFV_IFA;AFV_IFH;AFV_AFS;AFV_LEN;AFV_HEL;AFV_RUW;ALG_TOE";
const ITOBJECT: &str = "ITO_IDE;KWA_RIO;KWA_CUN;KWA_GRW;STD_GRW;ALG_TOE";
const META: &str = "ALG_ATL;ALG_VRS;ALG_DAT;ALG_OPD;ALG_UIT;ALG_OMS;ALG_EXP;ALG_TOE";

fn material(m: Materiaal) -> &'static str {
    match m {
        Materiaal::Beton => "BET",
        Materiaal::Pvc => "PVC",
        Materiaal::Pp => "PP",
        Materiaal::Pe => "PE",
        Materiaal::Gres => "GRE",
    }
}

fn sewage(s: Stelsel) -> &'static str {
    match s {
        Stelsel::Dwa => "DWA",
        Stelsel::Hwa | Stelsel::Itr => "HWA",
        Stelsel::Gwa => "GMD",
        Stelsel::Drainage | Stelsel::Druk | Stelsel::Vacuum | Stelsel::NietOpgegeven => "",
    }
}

fn field(s: &str) -> String {
    s.replace([';', '\n', '\r'], " ")
}

fn n(v: f64, d: usize) -> String {
    format!("{v:.d$}")
}

fn unique_ids(nets: &[&Net], names: Vec<Vec<String>>, taken: &mut BTreeSet<String>) -> Vec<Vec<String>> {
    let names: Vec<Vec<String>> = names.iter().map(|v| v.iter().map(|s| field(s)).collect()).collect();
    let mut used_in: BTreeMap<&str, BTreeSet<usize>> = BTreeMap::new();
    for (k, v) in names.iter().enumerate() {
        for s in v {
            used_in.entry(s.as_str()).or_default().insert(k);
        }
    }
    let mut out = Vec::new();
    for (k, v) in names.iter().enumerate() {
        let mut ids = Vec::new();
        for s in v {
            let base = if used_in[s.as_str()].len() > 1 { field(&format!("{}_{s}", nets[k].naam)) } else { s.clone() };
            let (mut id, mut nr) = (base.clone(), 1);
            while !taken.insert(id.clone()) {
                nr += 1;
                id = format!("{base}_{nr}");
            }
            ids.push(id);
        }
        out.push(ids);
    }
    out
}

pub fn tables(nets: &[&Net], rd: &dyn Fn(Metric) -> Result<XY, String>, date: &str, description: &str) -> Result<BTreeMap<&'static str, String>, String> {
    let mut knp = format!("{KNOOPPUNT}\n");
    let mut vrb = format!("{VERBINDING}\n");
    let mut profiles: BTreeMap<String, String> = BTreeMap::new();
    let mut taken = BTreeSet::new();
    let manholes = unique_ids(nets, nets.iter().map(|net| net.putten.iter().map(|p| p.naam.clone()).collect()).collect(), &mut taken);
    let pipes = unique_ids(nets, nets.iter().map(|net| (0..net.leidingen.len()).map(|i| net.naam_leiding(i)).collect()).collect(), &mut taken);
    for (k, net) in nets.iter().enumerate() {
        let id = &manholes[k];
        for (i, p) in net.putten.iter().enumerate() {
            let q = rd(p.xy)?;
            let (shape, breadth, length) = match p.maat {
                Some([breadth, length]) if length > 0.0 => ("RHK", n(breadth, 0), n(length, 0)),
                Some([breadth, _]) => ("RND", n(breadth, 0), n(breadth, 0)),
                None => Default::default(),
            };
            let bottom = net.bob_laagst(i);
            knp.push_str(&format!(
                "{};{};{};{};{};;{};RES;;BET;{};{};{};{};INS;;{};;;{}\n",
                id[i],
                field(&net.naam),
                field(&p.naam),
                n(q[0], 2),
                n(q[1], 2),
                p.delivered_ground().map(|v| n(v, 2)).unwrap_or_default(),
                shape,
                bottom.map(|v| n(v, 2)).unwrap_or_default(),
                breadth,
                length,
                if p.bestaand { "ACT" } else { "ONT" },
                field(&format!("{} {}{}", p.stelsel.told(), p.maat_text(), if net.bob_laagst_is_estimate(i) { ", KNP_BOK geschat" } else { "" })),
            ));
        }
        for (i, l) in net.leidingen.iter().enumerate() {
            let (pro, size, note) = match &l.vorm {
                None => (format!("{}{:.0}", material(l.materiaal), l.dn), format!("RND;{:.0};", l.materiaal.binnen(l.dn)), format!("{} DN {:.0}", l.materiaal.label(), l.dn)),
                Some(vorm) => {
                    let height = vorm.hoogte.map(|h| n(h, 0)).unwrap_or_default();
                    let shape = if vorm.hydx().is_empty() { &vorm.soort } else { vorm.hydx() };
                    (format!("{}{shape}{:.0}x{height}", material(l.materiaal), l.dn), format!("{};{:.0};{height}", vorm.hydx(), l.dn), l.label())
                }
            };
            profiles.entry(pro.clone()).or_insert_with(|| format!("{pro};{};{size};;;{}\n", material(l.materiaal), field(&note)));
            let estimated = match l.estimated() {
                [true, true] => ", BOB_KN1 en BOB_KN2 geschat",
                [true, false] => ", BOB_KN1 geschat",
                [false, true] => ", BOB_KN2 geschat",
                [false, false] => "",
            };
            vrb.push_str(&format!(
                "{};{};{};{};{};{};{};OPN;{};{};;{};{};;;;;{}\n",
                pipes[k][i],
                id[l.van],
                id[l.naar],
                if l.stelsel == Stelsel::Itr { "ITR" } else { "GSL" },
                pipes[k][i],
                l.bob_van.map(|z| n(z, 2)).unwrap_or_default(),
                l.bob_naar.map(|z| n(z, 2)).unwrap_or_default(),
                n(net.lengte(i), 2),
                sewage(l.stelsel),
                pro,
                if l.bestaand { "ACT" } else { "ONT" },
                field(&(if l.gwsw_soort() == l.stelsel.gwsw_leiding() && !sewage(l.stelsel).is_empty() { l.label() } else { format!("{} {} {}", l.label(), l.gwsw_soort(), l.stelsel.told()) } + estimated)),
            ));
        }
    }
    let mut out: BTreeMap<&'static str, String> = BTreeMap::new();
    out.insert("Knooppunt", knp);
    out.insert("Verbinding", vrb);
    out.insert("Profiel", format!("{PROFIEL}\n{}", profiles.into_values().collect::<String>()));
    for (name, header) in [("Kunstwerk", KUNSTWERK), ("Oppervlak", OPPERVLAK), ("Debiet", DEBIET), ("Verloop", VERLOOP), ("Nwrw", NWRW), ("ItObject", ITOBJECT)] {
        out.insert(name, format!("{header}\n"));
    }
    out.insert(
        "Meta",
        format!("{META}\n{};Open Infra Studio {};{date};;;{};Open Infra Studio (CIV_SEWER_EXPORT FORMAAT=HYDX);Kunstwerken, oppervlakken en debieten zijn niet ingevuld\n", FILES.len(), env!("CARGO_PKG_VERSION"), field(description)),
    );
    Ok(out)
}

pub fn write(dir: &Path, tables: &BTreeMap<&'static str, String>) -> Result<Vec<PathBuf>, String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let mut complete = Vec::new();
    for name in FILES {
        let path = dir.join(format!("{name}.csv"));
        let mut out = output::create(&path)?;
        out.write_all(tables.get(name).map(String::as_str).unwrap_or("").as_bytes()).map_err(|e| format!("{}: {e}", path.display()))?;
        complete.push(out.complete()?);
    }
    publish(complete)
}

fn publish(complete: Vec<output::Complete>) -> Result<Vec<PathBuf>, String> {
    let mut new: Vec<PathBuf> = Vec::new();
    for file in complete {
        match file.publish() {
            Ok(path) => new.push(path),
            Err(e) if new.is_empty() => return Err(e),
            Err(e) => {
                let names = new.iter().filter_map(|p| p.file_name()).map(|n| n.to_string_lossy()).collect::<Vec<_>>().join(", ");
                return Err(format!(
                    "{e}. {} {names}. {}",
                    tr("Alleen deze bestanden zijn nieuw:", "Only these files are new:"),
                    tr("Exporteer opnieuw voordat je de set gebruikt.", "Export again before you use the set.")
                ));
            }
        }
    }
    Ok(new)
}

pub fn today() -> String {
    let days = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() / 86_400).unwrap_or(0) as i64;
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + if m <= 2 { 1 } else { 0 };
    format!("{d:02}/{m:02}/{y}")
}

#[cfg(test)]
mod tests {
    use super::super::riool::{Leiding, Put};
    use super::*;

    fn net() -> Net {
        let mut a = Put::new("P1".into(), Metric::from_metres([100.0, 200.0]), Stelsel::Dwa, Some([1000.0, 0.0]));
        a.maaiveld = Some(1.25);
        let mut b = Put::new("P2".into(), Metric::from_metres([140.0, 200.0]), Stelsel::Dwa, Some([800.0, 800.0]));
        b.maaiveld = Some(1.10);
        let mut l = Leiding::new(0, 1, 250.0, Materiaal::Pvc, Stelsel::Dwa);
        l.bob_van = Some(-0.40);
        l.bob_naar = Some(-0.52);
        Net { naam: "Riool 1".into(), putten: vec![a, b], leidingen: vec![l], ..Net::default() }
    }

    #[test]
    fn hydx_tables() {
        let n = net();
        let t = tables(&[&n], &|p| Ok([p[0] + 100000.0, p[1] + 400000.0]), "04/11/2026", "test").unwrap();
        assert_eq!(t.len(), 10);
        let knp: Vec<&str> = t["Knooppunt"].lines().collect();
        assert_eq!(knp[0], KNOOPPUNT);
        let p1: Vec<&str> = knp[1].split(';').collect();
        assert_eq!(p1.len(), KNOOPPUNT.split(';').count());
        assert_eq!((p1[0], p1[3], p1[4], p1[6], p1[10], p1[11], p1[12], p1[14]), ("P1", "100100.00", "400200.00", "1.25", "RND", "-0.40", "1000", "INS"));
        let p2: Vec<&str> = knp[2].split(';').collect();
        assert_eq!((p2[10], p2[12], p2[13]), ("RHK", "800", "800"));
        let vrb: Vec<&str> = t["Verbinding"].lines().nth(1).unwrap().split(';').collect();
        assert_eq!(vrb.len(), VERBINDING.split(';').count());
        assert_eq!((vrb[1], vrb[2], vrb[3], vrb[5], vrb[6], vrb[7], vrb[8], vrb[9], vrb[11]), ("P1", "P2", "GSL", "-0.40", "-0.52", "OPN", "40.00", "DWA", "PVC250"));
        let pro: Vec<&str> = t["Profiel"].lines().nth(1).unwrap().split(';').collect();
        assert_eq!((pro[0], pro[1], pro[2]), ("PVC250", "PVC", "RND"));
        assert!(pro[3].parse::<f64>().unwrap() < 250.0, "inner diameter of a PVC DN 250");
        assert!(t["Meta"].lines().nth(1).unwrap().starts_with("10;Open Infra Studio"));
        assert_eq!(t["Kunstwerk"].lines().count(), 1);
    }

    #[test]
    fn duplicate_manhole_names_get_their_network() {
        let (a, mut b) = (net(), net());
        b.naam = "Riool 2".into();
        let t = tables(&[&a, &b], &|p| Ok(p.metres()), "04/11/2026", "").unwrap();
        assert!(t["Knooppunt"].contains("\nRiool 1_P1;") && t["Knooppunt"].contains("\nRiool 2_P1;"));
        assert!(t["Verbinding"].contains(";Riool 2_P1;Riool 2_P2;"));
    }

    fn assert_unique_ids(t: &BTreeMap<&'static str, String>) {
        let rows = |name: &str| -> Vec<Vec<String>> { t[name].lines().skip(1).map(|r| r.split(';').map(str::to_string).collect()).collect() };
        let (knp, vrb) = (rows("Knooppunt"), rows("Verbinding"));
        let manholes: BTreeSet<&str> = knp.iter().map(|r| r[0].as_str()).collect();
        assert_eq!(manholes.len(), knp.len(), "manhole UNI_IDE not unique:\n{}", t["Knooppunt"]);
        for col in [0, 4] {
            let ids: BTreeSet<&str> = vrb.iter().map(|r| r[col].as_str()).collect();
            assert_eq!(ids.len(), vrb.len(), "pipe {} not unique:\n{}", VERBINDING.split(';').nth(col).unwrap(), t["Verbinding"]);
        }
        for r in &vrb {
            assert!(manholes.contains(r[1].as_str()) && manholes.contains(r[2].as_str()), "pipe {} refers to a missing manhole", r[0]);
            assert!(!manholes.contains(r[0].as_str()), "pipe {} has the ID of a manhole", r[0]);
        }
    }

    #[test]
    fn duplicate_pipe_names_get_their_network() {
        let (a, mut b) = (net(), net());
        b.naam = "Riool 2".into();
        let t = tables(&[&a, &b], &|p| Ok(p.metres()), "04/11/2026", "").unwrap();
        assert_unique_ids(&t);
        assert!(t["Verbinding"].contains("\nRiool 1_P1-P2;Riool 1_P1;Riool 1_P2;GSL;Riool 1_P1-P2;"));
        assert!(t["Verbinding"].contains("\nRiool 2_P1-P2;Riool 2_P1;Riool 2_P2;GSL;Riool 2_P1-P2;"));
        let t = tables(&[&a], &|p| Ok(p.metres()), "04/11/2026", "").unwrap();
        assert!(t["Verbinding"].contains("\nP1-P2;P1;P2;GSL;P1-P2;"));
    }

    #[test]
    fn pipe_ids_unique_in_every_case() {
        let mut a = net();
        a.leidingen.push(a.leidingen[0].clone());
        let t = tables(&[&a], &|p| Ok(p.metres()), "04/11/2026", "").unwrap();
        assert_unique_ids(&t);
        assert!(t["Verbinding"].contains("\nP1-P2;P1;P2;") && t["Verbinding"].contains("\nP1-P2_2;P1;P2;"));
        let t = tables(&[&net(), &net()], &|p| Ok(p.metres()), "04/11/2026", "").unwrap();
        assert_unique_ids(&t);
        let mut c = net();
        c.putten[0].naam = "P;1".into();
        c.putten.push(Put::new("P 1".into(), Metric::from_metres([100.0, 210.0]), Stelsel::Dwa, Some([1000.0, 0.0])));
        c.putten.push(Put::new("P 1-P2".into(), Metric::from_metres([100.0, 220.0]), Stelsel::Dwa, Some([1000.0, 0.0])));
        c.leidingen.push(Leiding::new(2, 1, 250.0, Materiaal::Pvc, Stelsel::Dwa));
        let t = tables(&[&c], &|p| Ok(p.metres()), "04/11/2026", "").unwrap();
        assert_unique_ids(&t);
    }

    #[test]
    fn date_format() {
        let d = today();
        assert_eq!(d.len(), 10);
        assert_eq!(&d[2..3], "/");
    }
}
