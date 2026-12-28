use crate::{
    bridge,
    civiel::api,
    gis::{crs, planning},
};
pub fn dispatch(cmd: &str) {
    let (verb, rest) = cmd.split_once(char::is_whitespace).unwrap_or((cmd, ""));
    let verb = verb.to_ascii_uppercase();
    let args = api::Args::parse(rest);
    let Some(target) = bridge::target() else {
        bridge::error(crate::lang::tr("Geen tekening actief", "No active drawing"));
        return;
    };
    let site = bridge::site();
    let reply = bridge::take_reply_id();
    let (path, chosen) = crate::path_and_crs(rest);
    let path = path.to_string();
    std::thread::spawn(move || {
        bridge::with_command_context(target, site.clone(), reply, || {
            let result = (|| -> Result<String, String> {
                if verb == "GIS_PLAN_GML" {
                    crate::import::given_system(chosen.as_deref(), site.as_ref())?;
                    let site = site.as_ref().ok_or(crate::lang::tr("Stel eerst GIS_SITE in", "Set GIS_SITE first"))?;
                    if path.is_empty() {
                        return Err(crate::lang::tr("GIS_PLAN_GML <volledig pad naar GML> [EPSG:code]", "GIS_PLAN_GML <full path to the GML> [EPSG:code]").into());
                    }
                    return crate::plannen::import_path(site, std::path::Path::new(&path), chosen.as_deref(), &|_| {});
                }
                let client = planning::Client::new(
                    std::env::var("OPENINFRA_RP_API_KEY").unwrap_or_default(),
                )?;
                if verb == "GIS_PLAN_SEARCH" {
                    let point = match (args.f64("X")?, args.f64("Y")?) {
                        (Some(x), Some(y)) => [x, y],
                        (None, None) => {
                            let site = site
                                .as_ref()
                                .ok_or(crate::lang::tr("Geef X= en Y= in RD, of stel GIS_SITE in", "Give X= and Y= in RD, or set GIS_SITE"))?;
                            site.register_crs();
                            crs::transform(&site.crs, "EPSG:28992", [site.origin_e, site.origin_n])?
                        }
                        _ => return Err(crate::lang::tr("Geef zowel X= als Y= in RD", "Give both X= and Y= in RD").into()),
                    };
                    let plans = client.search(point)?;
                    let count = plans.len();
                    api::note(
                        "plans",
                        serde_json::to_value(plans).map_err(|e| e.to_string())?,
                    );
                    Ok(crate::lang::tr_format!("{count} IMRO-plannen gevonden", "{count} IMRO plans found"))
                } else {
                    let site = site.as_ref().ok_or(crate::lang::tr("Stel eerst GIS_SITE in", "Set GIS_SITE first"))?;
                    let id = args.str("PLAN").ok_or("GIS_PLAN_IMPORT PLAN=<plan-ID>")?;
                    let data = client.download(id)?;
                    crate::plannen::place(
                        site,
                        &data,
                        &format!("{}/plannen/{id}", planning::BASE),
                        &|_| {},
                    )
                }
            })();
            match result {
                Ok(message) => bridge::info(&message),
                Err(e) => bridge::error(&e),
            }
        })
    });
}
