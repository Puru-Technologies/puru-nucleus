//! First-run seeding — populate service databases and Jasper report templates
//! so a fresh native deployment can boot and run.
//!
//! Catalogs mirror the puru-has one-time setup code (HASOneTimeController,
//! V5/V7 migrations) and the puru_config schema in puru_auth. Everything is
//! idempotent: existing values are never overwritten, so hospital-specific
//! edits made later in the UI survive re-runs.

use crate::config::{self, NucleusConfig};
use crate::error::NucleusError;
use mysql_async::prelude::*;
use serde::Serialize;

/// GCS prefix under which jrxml report templates are published. The bucket
/// already uses `templates/` for other assets, so jrxml templates get their
/// own prefix. This is intentionally decoupled from the local path: files are
/// always laid down under `config-data/templates/` (see TEMPLATES_LOCAL_SUBDIR),
/// because puru-has hardcodes that location and we can't rename it here.
/// e.g. `jrxml-templates/opd/Invoice_Main.jrxml` ->
/// `{puru_data}/config-data/templates/opd/Invoice_Main.jrxml`.
const TEMPLATES_GCS_PREFIX: &str = "jrxml-templates/";

/// Local destination for templates, relative to puru_data_path. puru-has's
/// JasperService reads jrxml from `{puru_data}/config-data/templates/...`,
/// so this must not change even though the GCS prefix differs.
const TEMPLATES_LOCAL_SUBDIR: &[&str] = &["config-data", "templates"];

#[derive(Debug, Clone, Serialize)]
pub struct SeedSection {
    pub name: String,
    pub created: u64,
    pub skipped: u64,
    pub errors: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Default)]
pub struct SeedReport {
    pub sections: Vec<SeedSection>,
}

// ── puru_config defaults (puru_auth.puru_config) ─────────────────────────────
// Only rows whose config_value is still NULL/empty are filled in.

/// The data-root path the backend services should use, correct for the current
/// deployment mode: the path INSIDE the service containers in Docker mode, or the
/// native Windows path (from `puru_data_path`, or a sensible default) in native
/// mode. This is why a native box must not be left with the container's
/// `/data/puru`, and vice-versa.
fn service_data_root(config: &NucleusConfig) -> String {
    match config.deployment_mode {
        crate::config::DeploymentMode::Docker => "/data/puru".to_string(),
        crate::config::DeploymentMode::Native => {
            let configured = config.puru_data_path.as_deref().unwrap_or("").trim();
            if configured.is_empty() {
                "C:/PuruData".to_string()
            } else {
                configured.replace('\\', "/")
            }
        }
    }
}

/// Config keys nucleus fully owns and keeps correct for the current deployment
/// (filesystem paths, server IP, hospital identity). These are UPSERTED —
/// overwriting the service's own registry defaults — because a wrong-but-non-
/// empty value (e.g. the container's `/data/puru` path on a native Windows box,
/// or auth's registry default "localhost" for `puru.server.ip`) would
/// otherwise never be corrected by a fill-when-blank update. Everything else
/// is only filled when blank, so operator/UI edits through /auth-config are
/// preserved on re-runs.
const OVERRIDE_KEYS: &[&str] = &[
    "puru.data.root.dir",
    "service.pacs.storagePath",
    "puru.server.ip",
    "puru.ins.name",
];

fn config_defaults(config: &NucleusConfig) -> Vec<(&'static str, String)> {
    let data_root = service_data_root(config);
    let jwt_secret = generate_secret("jwt");
    let service_key = generate_secret("service-key");

    vec![
        ("jwt.secret", jwt_secret),
        ("jwtExpirationInMs", "86400000".into()),
        ("jwt.department.validity", "2592000".into()),
        ("jwt.staff.validity", "1800".into()),
        ("department.auth.default.pin", "1234".into()),
        ("puru.ins.name", config.hospital_code.clone()),
        ("puru.prod", "0".into()),
        ("env", "dev".into()),
        ("puru.server.ip", config.server_ip.clone()),
        ("puru.data.root.dir", data_root.clone()),
        ("puru.service.key", service_key),
        // Static defaults using the auth service's REAL keys. Hospital *identity*
        // (name / reg no / code / address / logo) is NOT hardcoded here — it's
        // pulled from the Firebase hospital doc in seed_puru_config below.
        ("hospital.country.code", "91".into()),
        ("hospital.phone.length", "10".into()),
        ("barcode.prefix.store", "ST".into()),
        ("barcode.prefix.ppin", "PP".into()),
        ("barcode.prefix.pathology", "PL".into()),
        ("barcode.prefix.patient", "PA".into()),
        ("barcode.prefix.employee", "EM".into()),
        ("barcode.prefix.department", "DP".into()),
        ("barcode.prefix.medicalSaleInvoice", "MS".into()),
        ("barcode.prefix.medicalToken", "MT".into()),
        ("barcode.prefix.opd", "OP".into()),
        ("barcode.prefix.ft", "FT".into()),
        ("barcode.prefix.ipd", "IP".into()),
        ("barcode.prefix.medicalInvoiceSale", "MI".into()),
        ("barcode.prefix.medicalInvoiceReturn", "MR".into()),
        ("port.auth", "8080".into()),
        ("port.has", "8082".into()),
        ("port.xenon", "8081".into()),
        ("port.pacs", "8083".into()),
        ("port.path", "8084".into()),
        ("port.neon", "8087".into()),
        ("port.hr", "8089".into()),
        ("module.radiology", "true".into()),
        ("module.pathology", "true".into()),
        ("module.inventory", "true".into()),
        ("module.ipd", "true".into()),
        ("module.hr", "false".into()),
        ("module.attendance", "false".into()),
        ("module.frontoffice", "true".into()),
        ("module.panchkarma", "false".into()),
        ("module.ayurved", "false".into()),
        ("feature.onlyRadiology", "false".into()),
        ("feature.waiverText", "".into()),
        ("feature.fetchPrescription", "false".into()),
        ("feature.additionalDiscountPharmacy", "false".into()),
        ("feature.additionalDiscountPerc", "0".into()),
        ("feature.allowSelfAsConsultant", "true".into()),
        ("feature.zipUploadMandatory", "false".into()),
        ("feature.onlyOffline", "false".into()),
        // SMTP switched off 2026-11-01: email goes through puru-comm → Cloud Function; no spring.mail.* seeds.
        // ("spring.mail.host", "".into()),
        // ("spring.mail.port", "587".into()),
        // ("spring.mail.username", "".into()),
        // ("spring.mail.password", "".into()),
        // ("spring.mail.properties.mail.smtp.auth", "false".into()),
        // ("spring.mail.properties.mail.smtp.starttls.enable", "false".into()),
        // ("spring.mail.properties.mail.smtp.ssl.trust", "".into()),
        (
            "service.pacs.storagePath",
            format!("{}/pacs", data_root.trim_end_matches('/')),
        ),
        ("service.pacs.aet", "PURUPACS".into()),
        ("service.neon.gstEnabled", "true".into()),
        ("service.neon.lowStockThreshold", "10".into()),
    ]
}

// ── ref_data catalog (puru_has.ref_data) ─────────────────────────────────────
// (type, string_key, string_value, int_value, user_editable)
// Mirrors HASOneTimeController insertRefData* methods.

const REF_DATA: &[(&str, &str, &str, i32, bool)] = &[
    // Property — REQUIRED at boot: VariableService ctor NPEs when missing
    ("Property", "hospital.name.hi", "", 0, true),
    ("Property", "hospital.line2.hi", "", 0, true),
    // DrugFrequency
    ("DrugFrequency", "Before Meal", "भोजन के पहले", 2, false),
    ("DrugFrequency", "After Meal", "भोजन के बाद", 2, false),
    ("DrugFrequency", "Empty Stomach Morning", "सुबह खाली पेट", 1, false),
    ("DrugFrequency", "Before Sleeping", "रात सोते समय", 1, false),
    ("DrugFrequency", "2 Hours After Meal", "भोजन के 2 घंटे बाद", 2, false),
    // SCLASS — one row per service type (the RefData entity enforces
    // UNIQUE(type, stringKey)). The UI consumes these via ServiceController,
    // which joins string_values with ';' — so the full class catalog lives
    // in a single semicolon-separated value per type.
    ("SCLASS", "DOC_CHARGE", "Visit;Repeat Visit;Ward Visit", 0, true),
    ("SCLASS", "BED", "Bed Shifting;Bed Allotment;Bed Daily Charge", 0, true),
    ("SCLASS", "WARD", "Nursing Charges;Admission", 0, true),
    ("SCLASS", "CASHFLOW", "Advance Deposit;Return Amount;Settle Amount;Advance Refund;Invoice Payment", 0, true),
    ("SCLASS", "PATIENT", "Add Patient;Edit Patient", 0, true),
    ("SCLASS", "PTEST", "Clinical Pathology;Biochemistry;Hematology;Cardiac Path;Serology;Micro Biology;Blood Bank;Hormones & Histopath;Cancer Marker;Cytology;Hormonal & Immunology;Histopath", 0, true),
    ("SCLASS", "RADIO", "CT Scan;MRI;X Ray;Cath Lab;Echo;Sonography USG", 0, true),
    ("SCLASS", "TREATMENT", "Panchkarma;Hydrotherapy;Massage Therapy;Physical Therapy;Yoga;Operation;Procedure", 0, true),
    // RoomType
    ("RoomType", "General", "General", 1, false),
    ("RoomType", "Semi Deluxe", "Semi Deluxe", 2, false),
    ("RoomType", "Deluxe", "Deluxe", 3, false),
    ("RoomType", "Private", "Private", 4, false),
    ("RoomType", "ICU", "ICU", 5, false),
];

// ── charge_category catalog (puru_has.charge_category) ───────────────────────
// (name, type ordinal, status ordinal, applicable, applicable_on_web)
// ChargeCategoryType: REGULAR=0, INTERNAL=2. ChargeCategoryStatus: WAITING_FOR_RATES=1.

const CHARGE_CATEGORIES: &[(&str, u8, u8, bool, bool)] = &[
    ("Normal", 0, 1, true, false),
    ("Online", 2, 1, false, true),
];

// ── puru_document_master catalog (puru_has.puru_document_master) ─────────────
// Main documents: (name, page_size, orientation, height, width, template, format)
// PageSize: A4=4, A5=5, CUSTOM=6. PageOrientation: LANDSCAPE=0, PORTRAIT=1.
// DocumentFormat: PDF=0, XLSX=3, PNG=4. Mirrors setupDocumentTypes + V5/V7 migrations.

const DOC_MASTER_MAIN: &[(&str, u8, u8, i32, i32, &str, u8)] = &[
    ("PuruQRCode", 6, 1, 216, 216, "PuruQRCode.jrxml", 4),
    ("Invoice", 4, 1, 842, 595, "Invoice_Main.jrxml", 0),
    ("Prescription", 4, 1, 842, 595, "OPDMain2.jrxml", 0),
    ("IPD_Admission", 4, 1, 842, 595, "IPD_Admission_1.jrxml", 0),
    ("IPD_Discharge_Summary", 4, 1, 842, 595, "Discharge_Summary_1.jrxml", 0),
    ("FinancialTransaction_Receipt", 5, 0, 420, 595, "Payment_Receipt_2.jrxml", 0),
    ("DailyStats", 4, 1, 842, 595, "DailyStats-2.jrxml", 0),
    ("ExternallyUploadedDoc", 4, 1, 842, 595, "", 3),
    ("ServiceChargeSheet", 4, 1, 842, 595, "", 3),
    ("UploadResultSheet", 4, 1, 842, 595, "", 3),
    ("ADVANCED_INVOICE_REGULAR", 4, 1, 842, 595, "advanced/Invoice_Regular_Main.jrxml", 0),
    ("ADVANCED_INVOICE_AYUSHMAN", 4, 1, 842, 595, "advanced/Invoice_Ayushman_Main.jrxml", 0),
    ("ADVANCED_INVOICE_TPA", 4, 1, 842, 595, "advanced/Invoice_TPA_Main.jrxml", 0),
    ("ADVANCED_ESTIMATE_REGULAR", 4, 1, 842, 595, "advanced/Invoice_Regular_Main.jrxml", 0),
    ("ADVANCED_ESTIMATE_AYUSHMAN", 4, 1, 842, 595, "advanced/Invoice_Ayushman_Main.jrxml", 0),
    ("ADVANCED_ESTIMATE_TPA", 4, 1, 842, 595, "advanced/Invoice_TPA_Main.jrxml", 0),
];

// Sub-reports: (name, template, sr_template_key, sr_parameter_map_key, sr_datasource_key)
const DOC_MASTER_SUB: &[(&str, &str, &str, &str, Option<&str>)] = &[
    ("ActiveServiceStat-SClassList", "ActiveServiceStat-SClassList.jrxml", "SubServiceResultSubReport", "SubServiceResultSubReportParamMap", Some("SubServiceResultSubReportDataSource")),
    ("ActiveServiceStat-ServiceNameList", "ActiveServiceStat-ServiceNameList.jrxml", "SubReport2", "SubReport2ParamMap", Some("SubReport2DataSource")),
    ("FT_Detail_By_User", "FT_Detail_By_User.jrxml", "FTSubReport", "FTSubReportParamMap", Some("FTSubReportDataSource")),
    ("Bill_Type1", "Bill_Type1.jrxml", "SubServiceResultSubReport", "SubServiceResultSubReportParamMap", Some("SubServiceResultSubReportDataSource")),
    ("Bill_Type2", "Bill_Type2.jrxml", "SubServiceResultSubReport", "SubServiceResultSubReportParamMap", Some("SubServiceResultSubReportDataSource")),
    ("PatientInfoHeader", "PatientInfoHeader.jrxml", "PatientHeaderSubReport", "PatientInfoMap", Some("SubDataSource")),
    ("PPINBarcode", "PPINBarcode.jrxml", "PPINBarcodeSubReportTemplate", "PPINBarcodeSubReportParameterMap", Some("PPINBarcodeSubReportDataSource")),
    ("PatientInfoHeaderType2", "PatientInfoHeaderType2.jrxml", "PatientHeaderSubReportTemplate", "PatientHeaderSubReportParameterMap", Some("PatientHeaderSubReportDataSource")),
    ("ConsultantHeader", "ConsultantHeader.jrxml", "ConsultantHeaderSubReportTemplate", "ConsultantHeaderSubReportParameterMap", Some("ConsultantHeaderSubReportDataSource")),
    ("DrugP2", "DrugP2.jrxml", "DrugPrescriptionSubReportTemplate", "DrugPrescriptionSubReportParameterMap", Some("DrugPrescriptionSubReportDataSource")),
    ("Hospital-Name-Header-Hindi", "Hospital-Name-Header-Hindi.jrxml", "SubReport1Template", "SubReport1ParameterMap", Some("SubReport1DataSource")),
    ("Footer1", "Footer1.jrxml", "Footer1Template", "Footer1ParameterMap", Some("Footer1DataSource")),
    ("ADVANCED_SUBREPORT_HEADER_REGULAR", "advanced/SubReport_Header_Regular.jrxml", "HeaderSubReport", "HeaderParams", None),
    ("ADVANCED_SUBREPORT_HEADER_AYUSHMAN", "advanced/SubReport_Header_Ayushman.jrxml", "HeaderSubReport", "HeaderParams", None),
    ("ADVANCED_SUBREPORT_HEADER_TPA", "advanced/SubReport_Header_TPA.jrxml", "HeaderSubReport", "HeaderParams", None),
    ("ADVANCED_SUBREPORT_BODY_DETAIL", "advanced/SubReport_Body_Detail.jrxml", "BodySubReport", "BodyParams", Some("ServiceData")),
    ("ADVANCED_SUBREPORT_BODY_PER_DAY", "advanced/SubReport_Body_PerDay.jrxml", "BodySubReport", "BodyParams", Some("ServiceData")),
    ("ADVANCED_SUBREPORT_BODY_GROUPED", "advanced/SubReport_Body_Grouped.jrxml", "BodySubReport", "BodyParams", Some("ServiceData")),
    ("ADVANCED_SUBREPORT_BODY_SUMMARY", "advanced/SubReport_Body_Summary.jrxml", "BodySubReport", "BodyParams", Some("CategorySummaryData")),
    ("ADVANCED_SUBREPORT_BODY_PACKAGE_ONLY", "advanced/SubReport_Body_PackageOnly.jrxml", "BodySubReport", "BodyParams", Some("PackageData")),
    ("ADVANCED_SUBREPORT_PACKAGE_TABLE", "advanced/SubReport_PackageTable.jrxml", "PackageTableSubReport", "PackageTableParams", Some("PackageData")),
    ("ADVANCED_SUBREPORT_FOOTER", "advanced/SubReport_Footer.jrxml", "FooterSubReport", "FooterParams", None),
];

// ── service rows (puru_has.service) ──────────────────────────────────────────
// Bootstrap services the front-desk workflows rely on (PreloadService maps
// CASHFLOW services by sClass at runtime). Mirrors enterCashflowService and
// submitPatientServices in HASOneTimeController.
// (name, s_class, ServiceType ordinal, internal) — CASHFLOW=6, PATIENT=8.

const HAS_SERVICES: &[(&str, &str, u8, bool)] = &[
    ("Advance Deposit", "Advance Deposit", 6, false),
    ("Settle Amount", "Settle Amount", 6, true),
    ("Return Amount", "Return Amount", 6, false),
    ("Advance Refund", "Advance Refund", 6, false),
    ("Payment Against Invoice", "Invoice Payment", 6, false),
    ("Patient Registration", "Add Patient", 8, false),
    ("Edit Patient", "Edit Patient", 8, false),
];

// ── Entry point ──────────────────────────────────────────────────────────────

pub async fn run_seed(
    seed_db: bool,
    seed_templates: bool,
) -> Result<SeedReport, NucleusError> {
    let config = config::load_config()?;
    let mut report = SeedReport::default();

    if seed_db {
        let pool = create_mysql_pool(&config);
        report.sections.push(seed_puru_config(&pool, &config).await);
        // HAS creates these tables itself; on a site without HAS (e.g. a
        // radiology-only clinic) seeding them is ~70 "table doesn't exist" errors.
        if has_schema_present(&pool).await {
            report.sections.push(seed_ref_data(&pool).await);
            report.sections.push(seed_charge_categories(&pool).await);
            report.sections.push(seed_document_master(&pool).await);
            report.sections.push(seed_has_services(&pool).await);
        } else {
            tracing::info!("Seed: puru_has has no tables (HAS not installed) — skipping HAS defaults");
        }
        let _ = pool.disconnect().await;
    }

    if seed_templates {
        report.sections.push(seed_jrxml_templates(&config).await);
    }

    Ok(report)
}

/// Auth's app port. The role/user bootstrap endpoint (`/init1`) lives here and
/// is unauthenticated (see puru-auth SecurityConfiguration permitAll list).
const AUTH_HTTP_PORT: u16 = 8080;

/// Bootstrap auth's roles, privileges, and the root user by calling auth's own
/// unauthenticated `GET /init1` — the same endpoint the front-end "init" flow
/// hits. This runs AFTER auth has started for the first time (its tables must
/// exist), so we poll `/init1/status` until auth answers.
///
/// Idempotent twice over: we skip entirely when roles already exist, and
/// `/init1` itself checks-before-create. Returns auth's human-readable summary
/// (which includes the root login), or a clear error if auth never came up.
pub async fn init_auth_roles() -> Result<String, NucleusError> {
    let base = format!("http://127.0.0.1:{}", AUTH_HTTP_PORT);
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(120))
        .build()
        .map_err(|e| NucleusError::Internal(format!("http client: {}", e)))?;

    // 1. Wait for auth to answer — first boot (create schema + start Tomcat)
    //    can take ~30s, and this step may fire right after we launch it.
    let status_url = format!("{}/init1/status", base);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(180);
    let mut existing_roles: i64 = 0;
    let mut exited_polls = 0u32;
    loop {
        if let Ok(resp) = client.get(&status_url).send().await {
            if resp.status().is_success() {
                if let Ok(json) = resp.json::<serde_json::Value>().await {
                    existing_roles = json.get("totalRoles").and_then(|v| v.as_i64()).unwrap_or(0);
                }
                break;
            }
        }
        // Native: if auth's process is gone it will never answer — fail now
        // (with its log) instead of after the full 3 minutes.
        if crate::services::auth_process_exited() {
            exited_polls += 1;
        } else {
            exited_polls = 0;
        }
        let exited = exited_polls >= 3;
        if exited || std::time::Instant::now() >= deadline {
            let why = if exited {
                "puru-auth stopped (its process exited)".to_string()
            } else {
                format!("puru-auth did not become reachable on :{} within 3 minutes", AUTH_HTTP_PORT)
            };
            return Err(NucleusError::Internal(with_auth_log_tail(format!(
                "{} — cannot initialize roles/root user",
                why
            ))
            .await));
        }
        tokio::time::sleep(std::time::Duration::from_secs(3)).await;
    }

    // 2. Already bootstrapped? Leave it alone.
    if existing_roles > 0 {
        tracing::info!(
            "Auth init: {} roles already present — skipping /init1",
            existing_roles
        );
        return Ok(format!("Already initialized ({} roles present)", existing_roles));
    }

    // 3. Bootstrap: seed roles/privileges + create the root user.
    let init_url = format!("{}/init1", base);
    let resp = client
        .get(&init_url)
        .send()
        .await
        .map_err(|e| NucleusError::Internal(format!("auth /init1 request failed: {}", e)))?;
    let ok = resp.status().is_success();
    let body = resp.text().await.unwrap_or_default();
    if !ok {
        return Err(NucleusError::Internal(format!(
            "auth /init1 returned an error: {}",
            body
        )));
    }
    tracing::info!("Auth init (/init1): {}", body);
    Ok(body)
}

/// Append the last lines of auth's log to a setup error, so the operator sees
/// *why* auth isn't up (DB error, port in use, …) without hunting for the file.
async fn with_auth_log_tail(msg: String) -> String {
    let tail = crate::services::auth_log_tail(15).await;
    if tail.trim().is_empty() {
        return msg;
    }
    // Stack-trace lines can be very long; keep the error readable.
    let lines: Vec<String> = tail
        .lines()
        .map(|l| if l.chars().count() > 300 { format!("{}…", l.chars().take(300).collect::<String>()) } else { l.to_string() })
        .collect();
    format!("{}\n\nLast lines of the auth log:\n{}", msg, lines.join("\n"))
}

/// True once HAS has created its schema (`puru_has.ref_data`).
async fn has_schema_present(pool: &mysql_async::Pool) -> bool {
    let Ok(mut conn) = pool.get_conn().await else { return false };
    let n: Option<u64> = conn
        .query_first(
            "SELECT COUNT(*) FROM information_schema.tables \
             WHERE table_schema = 'puru_has' AND table_name = 'ref_data'",
        )
        .await
        .unwrap_or(None);
    n.unwrap_or(0) > 0
}

/// Wait until auth has created `puru_auth.puru_config` on its first boot.
///
/// The puru_config seed inserts into that table, but on a fresh install it only
/// exists once auth's Hibernate has run — which can be after the health check
/// returns. Auth then can't finish booting until the seed lands (it needs
/// `hospital.code`), so seeding too early leaves both stuck. Returns false on
/// timeout; the caller seeds anyway and reports what failed.
pub async fn wait_for_auth_schema(timeout: std::time::Duration) -> bool {
    let Ok(config) = config::load_config() else { return false };
    let pool = create_mysql_pool(&config);
    let deadline = std::time::Instant::now() + timeout;
    let mut found = false;
    let mut exited_polls = 0u32;
    while std::time::Instant::now() < deadline {
        // Native: auth creates this table itself — if its process is gone the
        // table won't appear, so stop waiting (the caller seeds anyway).
        if crate::services::auth_process_exited() {
            exited_polls += 1;
            if exited_polls >= 3 {
                tracing::warn!("Setup: puru-auth process exited — not waiting for puru_auth.puru_config");
                break;
            }
        } else {
            exited_polls = 0;
        }
        if let Ok(mut conn) = pool.get_conn().await {
            let n: Option<u64> = conn
                .query_first(
                    "SELECT COUNT(*) FROM information_schema.tables \
                     WHERE table_schema = 'puru_auth' AND table_name = 'puru_config'",
                )
                .await
                .unwrap_or(None);
            if n.unwrap_or(0) > 0 {
                found = true;
                break;
            }
        }
        tokio::time::sleep(std::time::Duration::from_secs(5)).await;
    }
    let _ = pool.disconnect().await;
    found
}

fn create_mysql_pool(config: &NucleusConfig) -> mysql_async::Pool {
    let opts = mysql_async::OptsBuilder::default()
        .ip_or_hostname(config.mysql_host.clone())
        .tcp_port(config.mysql_port)
        .user(Some(config.mysql_user.clone()))
        .pass(Some(config.mysql_password.clone()));
    mysql_async::Pool::new(opts)
}

fn generate_secret(salt: &str) -> String {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(salt.as_bytes());
    hasher.update(std::process::id().to_le_bytes());
    hasher.update(format!("{:?}", std::time::SystemTime::now()).as_bytes());
    hasher
        .finalize()
        .iter()
        .map(|b| format!("{:02x}", b))
        .collect()
}

// ── DB seeders ───────────────────────────────────────────────────────────────

async fn seed_puru_config(pool: &mysql_async::Pool, config: &NucleusConfig) -> SeedSection {
    let mut section = SeedSection {
        name: "puru_config (puru_auth)".into(),
        created: 0,
        skipped: 0,
        errors: Vec::new(),
    };

    let mut conn = match pool.get_conn().await {
        Ok(c) => c,
        Err(e) => {
            section.errors.push(format!("connect: {}", e));
            return section;
        }
    };

    for (key, value) in config_defaults(config) {
        let result = if OVERRIDE_KEYS.contains(&key) {
            // Managed infra/path/identity key — upsert so a wrong non-empty value
            // (e.g. a Docker path on a native box, or auth's registry default
            // "localhost" for puru.server.ip) is corrected, not just filled-when-blank.
            conn.exec_drop(
                "INSERT INTO puru_auth.puru_config (config_key, config_value) VALUES (?, ?) \
                 ON DUPLICATE KEY UPDATE config_value = VALUES(config_value)",
                (key, value.as_str()),
            )
            .await
        } else {
            // Business default — insert if missing; otherwise fill only when blank.
            // Must be an INSERT-based upsert (not a bare UPDATE) because
            // puru-auth's DbConfigLoader runs INSERT IGNORE at boot with its own
            // registry defaults BEFORE this seed step; a bare UPDATE with a
            // fill-when-blank WHERE clause matches zero rows for every key auth
            // already seeded with a non-empty default, so nucleus's value would
            // silently lose. This ON DUPLICATE branch keeps operator UI edits
            // via /auth-config intact (non-empty stays), yet still fills in when
            // the row is absent or truly blank.
            conn.exec_drop(
                "INSERT INTO puru_auth.puru_config (config_key, config_value) VALUES (?, ?) \
                 ON DUPLICATE KEY UPDATE config_value = \
                     IF(config_value IS NULL OR config_value = '', VALUES(config_value), config_value)",
                (key, value.as_str()),
            )
            .await
        };
        match result {
            Ok(()) => {
                if conn.affected_rows() > 0 {
                    section.created += 1;
                } else {
                    section.skipped += 1;
                }
            }
            Err(e) => section.errors.push(format!("{}: {}", key, e)),
        }
    }

    // Fill hospital identity (name / reg no / code / address / logo) from the
    // Firebase hospital doc — the cloud is the source of truth for these. Fill
    // blanks only, so a local edit isn't clobbered.
    if !config.hospital_code.is_empty() {
        if let Ok(client) = crate::firestore::FirestoreClient::new_from_config().await {
            if let Ok(doc) = client.get_hospital(&config.hospital_code).await {
                for (key, value) in hospital_identity_config(&doc.fields, config) {
                    if value.is_empty() {
                        continue;
                    }
                    // Firebase is the source of truth for hospital identity —
                    // when the cloud has a value, it wins over auth's registry
                    // defaults (most are NULL, but hospital.country.code=91
                    // etc. would otherwise defeat blank-fill). Empty Firebase
                    // values are skipped above so we never null out a real row.
                    let r = conn
                        .exec_drop(
                            "INSERT INTO puru_auth.puru_config (config_key, config_value) VALUES (?, ?) \
                             ON DUPLICATE KEY UPDATE config_value = VALUES(config_value)",
                            (key, value.as_str()),
                        )
                        .await;
                    match r {
                        Ok(()) => {
                            if conn.affected_rows() > 0 {
                                section.created += 1;
                            } else {
                                section.skipped += 1;
                            }
                        }
                        Err(e) => section.errors.push(format!("{}: {}", key, e)),
                    }
                }
            }
        }
    }

    section
}

/// Hospital identity config sourced from the Firebase hospital doc, keyed with
/// the auth service's real `puru_config` keys. Empty cloud values are skipped by
/// the caller so they don't overwrite anything.
fn hospital_identity_config(
    fields: &std::collections::HashMap<String, serde_json::Value>,
    config: &NucleusConfig,
) -> Vec<(&'static str, String)> {
    let s = |k: &str| -> String {
        fields
            .get(k)
            .and_then(|v| v.get("stringValue"))
            .and_then(|x| x.as_str())
            .unwrap_or("")
            .to_string()
    };
    // Firestore booleanValue → "1"/"0"; empty string when the field is absent
    // (so the pair is skipped rather than forcing a value).
    let b = |k: &str| -> String {
        match fields
            .get(k)
            .and_then(|v| v.get("booleanValue"))
            .and_then(|x| x.as_bool())
        {
            Some(true) => "1".to_string(),
            Some(false) => "0".to_string(),
            None => String::new(),
        }
    };
    let short = {
        let sn = s("shortName");
        if sn.is_empty() { config.hospital_code.clone() } else { sn }
    };
    let line2 = {
        let l = s("line2");
        if l.is_empty() { s("address") } else { l }
    };
    vec![
        ("hospital.name.en", s("name")),
        ("hospital.reg.no", s("registrationNo")),
        ("hospital.code", short),
        ("hospital.line2.en", line2),
        ("hospital.line3.en", s("line3")),
        ("hospital.logo.url", s("logoUrl")),
        // PACS online mode + its coupled cluster. `pacs.online.mode=1` REQUIRES a
        // non-blank `pacs.cluster.name` or auth aborts at boot (ClusterResolver
        // validateOnBoot), so both are sourced from Firebase together:
        //   onlineAllowed (bool)  → pacs.online.mode (1/0)
        //   propertyCluster (str) → pacs.cluster.name (resolver fills cloud.puru.*)
        ("pacs.online.mode", b("onlineAllowed")),
        ("pacs.cluster.name", s("propertyCluster")),
    ]
}

async fn seed_ref_data(pool: &mysql_async::Pool) -> SeedSection {
    let mut section = SeedSection {
        name: "ref_data (puru_has)".into(),
        created: 0,
        skipped: 0,
        errors: Vec::new(),
    };

    let mut conn = match pool.get_conn().await {
        Ok(c) => c,
        Err(e) => {
            section.errors.push(format!("connect: {}", e));
            return section;
        }
    };

    for (rd_type, key, value, int_value, editable) in REF_DATA {
        // Row identity: (type, string_key) — the RefData entity enforces this
        // as a unique constraint (uc_refdata_type). Never match on the value:
        // values are edited in the UI and re-matching them would attempt a
        // duplicate insert on every subsequent seed run.
        let result = conn
            .exec_drop(
                "INSERT INTO puru_has.ref_data \
                 (type, string_key, string_value, int_value, user_editable) \
                 SELECT ?, ?, ?, ?, ? FROM DUAL \
                 WHERE NOT EXISTS (\
                     SELECT 1 FROM puru_has.ref_data \
                     WHERE type = ? AND string_key = ?\
                 )",
                (*rd_type, *key, *value, *int_value, *editable, *rd_type, *key),
            )
            .await;
        match result {
            Ok(()) => {
                if conn.affected_rows() > 0 {
                    section.created += 1;
                } else {
                    section.skipped += 1;
                }
            }
            Err(e) => section.errors.push(format!("{}/{}: {}", rd_type, key, e)),
        }
    }

    section
}

async fn seed_charge_categories(pool: &mysql_async::Pool) -> SeedSection {
    let mut section = SeedSection {
        name: "charge_category (puru_has)".into(),
        created: 0,
        skipped: 0,
        errors: Vec::new(),
    };

    let mut conn = match pool.get_conn().await {
        Ok(c) => c,
        Err(e) => {
            section.errors.push(format!("connect: {}", e));
            return section;
        }
    };

    for (name, cc_type, status, applicable, on_web) in CHARGE_CATEGORIES {
        let result = conn
            .exec_drop(
                "INSERT IGNORE INTO puru_has.charge_category \
                 (name, type, status, applicable, applicable_on_web) \
                 VALUES (?, ?, ?, ?, ?)",
                (*name, *cc_type, *status, *applicable, *on_web),
            )
            .await;
        match result {
            Ok(()) => {
                if conn.affected_rows() > 0 {
                    section.created += 1;
                } else {
                    section.skipped += 1;
                }
            }
            Err(e) => section.errors.push(format!("{}: {}", name, e)),
        }
    }

    section
}

async fn seed_document_master(pool: &mysql_async::Pool) -> SeedSection {
    let mut section = SeedSection {
        name: "puru_document_master (puru_has)".into(),
        created: 0,
        skipped: 0,
        errors: Vec::new(),
    };

    let mut conn = match pool.get_conn().await {
        Ok(c) => c,
        Err(e) => {
            section.errors.push(format!("connect: {}", e));
            return section;
        }
    };

    for (name, page_size, orientation, height, width, template, format) in DOC_MASTER_MAIN {
        let result = conn
            .exec_drop(
                "INSERT IGNORE INTO puru_has.puru_document_master \
                 (last_modified_by, last_time_updated, height, width, is_sub_report, \
                  name, orientation, page_size, preferred_format, template_name) \
                 VALUES (1, NOW(), ?, ?, 0, ?, ?, ?, ?, ?)",
                (*height, *width, *name, *orientation, *page_size, *format, *template),
            )
            .await;
        match result {
            Ok(()) => {
                if conn.affected_rows() > 0 {
                    section.created += 1;
                } else {
                    section.skipped += 1;
                }
            }
            Err(e) => section.errors.push(format!("{}: {}", name, e)),
        }
    }

    for (name, template, sr_template, sr_params, sr_datasource) in DOC_MASTER_SUB {
        let result = conn
            .exec_drop(
                "INSERT IGNORE INTO puru_has.puru_document_master \
                 (last_modified_by, last_time_updated, height, width, is_sub_report, \
                  name, template_name, sr_template_key, sr_parameter_map_key, sr_datasource_key) \
                 VALUES (1, NOW(), 0, 0, 1, ?, ?, ?, ?, ?)",
                (*name, *template, *sr_template, *sr_params, *sr_datasource),
            )
            .await;
        match result {
            Ok(()) => {
                if conn.affected_rows() > 0 {
                    section.created += 1;
                } else {
                    section.skipped += 1;
                }
            }
            Err(e) => section.errors.push(format!("{}: {}", name, e)),
        }
    }

    section
}

async fn seed_has_services(pool: &mysql_async::Pool) -> SeedSection {
    let mut section = SeedSection {
        name: "service rows (puru_has)".into(),
        created: 0,
        skipped: 0,
        errors: Vec::new(),
    };

    let mut conn = match pool.get_conn().await {
        Ok(c) => c,
        Err(e) => {
            section.errors.push(format!("connect: {}", e));
            return section;
        }
    };

    for (name, s_class, svc_type, internal) in HAS_SERVICES {
        // ID scheme mirrors HASService::getIdForNewService — max id of the
        // type + 1, falling back to ordinal * 1000 + 1 for the first row.
        // operation_status 1 = OperationStatus::ACTIVE.
        let result = conn
            .exec_drop(
                "INSERT INTO puru_has.service \
                 (id, name, s_class, type, internal, allowed_from_web, \
                  multiple_qty_allowed, operation_status, sub_service_present, \
                  for_primary_key, periodic, require_specialist, variable_name, \
                  variable_rate) \
                 SELECT x.next_id, ?, ?, ?, ?, 0, 0, 1, 0, 0, 0, 0, 0, 0 \
                 FROM (\
                     SELECT GREATEST(\
                         COALESCE(MAX(id) + 1, 0), ? * 1000 + 1\
                     ) AS next_id \
                     FROM puru_has.service WHERE type = ?\
                 ) AS x \
                 WHERE NOT EXISTS (SELECT 1 FROM puru_has.service WHERE name = ?)",
                (
                    *name, *s_class, *svc_type, *internal, *svc_type, *svc_type, *name,
                ),
            )
            .await;
        match result {
            Ok(()) => {
                if conn.affected_rows() > 0 {
                    section.created += 1;
                } else {
                    section.skipped += 1;
                }
            }
            Err(e) => section.errors.push(format!("{}: {}", name, e)),
        }
    }

    section
}

// ── Jasper template seeder ───────────────────────────────────────────────────

async fn seed_jrxml_templates(config: &NucleusConfig) -> SeedSection {
    let mut section = SeedSection {
        name: "jrxml templates".into(),
        created: 0,
        skipped: 0,
        errors: Vec::new(),
    };

    let data_root = config.puru_data_path.as_deref().unwrap_or("");
    if data_root.is_empty() {
        section
            .errors
            .push("puru_data_path is not set in nucleus.toml".into());
        return section;
    }

    match download_templates(data_root).await {
        Ok((created, skipped)) => {
            section.created = created;
            section.skipped = skipped;
        }
        Err(e) => section.errors.push(format!(
            "{} (templates are published as individual objects under \
             gs://<release-bucket>/{}<...> mirroring the config-data/templates \
             directory layout)",
            e.user_message(),
            TEMPLATES_GCS_PREFIX
        )),
    }

    section
}

/// Mirror every template object under the GCS prefix into puru_data, preserving
/// the folder structure. Files already present locally are NEVER overwritten —
/// hospitals customize their jrxml templates and a re-run must not clobber them.
async fn download_templates(data_root: &str) -> Result<(u64, u64), NucleusError> {
    let cred_path = crate::releases::get_credentials_path()?;
    let client = crate::releases::create_gcs_client(&cred_path).await?;

    let objects = crate::releases::list_gcs_objects(&client, TEMPLATES_GCS_PREFIX).await?;

    let root = std::path::Path::new(data_root);
    let (mut created, mut skipped) = (0u64, 0u64);

    for key in objects {
        // Strip the GCS prefix; the remainder is the path under the local
        // config-data/templates directory. Re-root it there (the bucket prefix
        // and the local path are deliberately different).
        let rel = key.strip_prefix(TEMPLATES_GCS_PREFIX).unwrap_or(key.as_str());
        if rel.is_empty() {
            continue;
        }

        // Build the local path component by component so '/' separators in the
        // object key resolve correctly on every platform.
        let mut local = root.to_path_buf();
        for part in TEMPLATES_LOCAL_SUBDIR {
            local.push(part);
        }
        for comp in rel.split('/').filter(|c| !c.is_empty()) {
            local.push(comp);
        }

        if local.exists() {
            skipped += 1;
            continue;
        }

        crate::releases::download_gcs_to_file(&client, &key, &local).await?;
        created += 1;
    }

    tracing::info!(
        "Templates: {} new files downloaded under {}, {} existing kept",
        created,
        root.join("config-data").join("templates").display(),
        skipped
    );
    Ok((created, skipped))
}

// ════════════════════════════════════════════════════════════════════════════
// MASTER DATA — user-triggered, separate from first-run.
// ════════════════════════════════════════════════════════════════════════════
//
// run_master_data_seed runs only on explicit user request (UI button / CLI
// flag / dedicated daemon route). Catalogues here mirror the long-running
// curation done in production hospitals, normalised down to canonical
// s_class values (CT Scan, MRI, X Ray, Sonography USG, Echo, Cath Lab).
//
// Existing rows are never overwritten — the idempotency check uses
// (name, s_class, type) so duplicate names across modalities (e.g. an
// "Ankle Joint" under both CT Scan and MRI) all land correctly.

// Radiology services — type = ServiceType.RADIO ordinal (2 in puru-carbon).
// Source: bargad_puru_has.service WHERE type = 2, normalised:
//   • trim whitespace on name + s_class
//   • drop Physio rows misfiled under MRI
//   • drop billing / aggregate rows (ADMINISTRATIVE CHARGES, Ct Charge,
//     Radiology Test)
//   • collapse case / spelling variants of s_class onto canonical values
//   • drop anything that doesn't land in the canonical set.
const HAS_RADIOLOGY_SERVICES: &[(&str, &str)] = &[
    ("3 D FACE", "CT Scan"),
    ("3D FACE", "CT Scan"),
    ("ABDOMEN PLAIN", "CT Scan"),
    ("Angio Brain", "CT Scan"),
    ("Ankle Joint", "CT Scan"),
    ("Ankle Joint With Contrast", "CT Scan"),
    ("Arm / Forearm", "CT Scan"),
    ("Arm / Forearm With Contrast", "CT Scan"),
    ("AROTOGRAM", "CT Scan"),
    ("B/L LOWER LIMB ANGIO", "CT Scan"),
    ("B/L UPPER LIMB ANGIO", "CT Scan"),
    ("Both Shoulder", "CT Scan"),
    ("Brain", "CT Scan"),
    ("Brain With Contrast", "CT Scan"),
    ("Brain, Orbits With Contrast", "CT Scan"),
    ("Cervical Spine", "CT Scan"),
    ("Cervico Dorsal Spine", "CT Scan"),
    ("Chest ,Thorax", "CT Scan"),
    ("Chest 3D", "CT Scan"),
    ("Chest, Thorax With Contrast", "CT Scan"),
    ("CISTERNOGRAM", "CT Scan"),
    ("CT ABDOMEN TRIPLE PHASE", "CT Scan"),
    ("CT AORTAGRAM", "CT Scan"),
    ("CT IVP", "CT Scan"),
    ("CT PNS", "CT Scan"),
    ("CT Pulmonary Angio", "CT Scan"),
    ("CT UROGRAM / UROGRAPHY", "CT Scan"),
    ("CVJ", "CT Scan"),
    ("Dorsal Spine", "CT Scan"),
    ("Dorso Lumbar Spine", "CT Scan"),
    ("Elbow Joint", "CT Scan"),
    ("Elbow Joint With Contrast", "CT Scan"),
    ("ENTEROGRAPHY", "CT Scan"),
    ("ENTEROGROPHY (ABDOMEN)", "CT Scan"),
    ("Facial Bone", "CT Scan"),
    ("Facial Bone, Brain With Contrast", "CT Scan"),
    ("Foot", "CT Scan"),
    ("Foot With Contrast", "CT Scan"),
    ("Head", "CT Scan"),
    ("Hip Joint", "CT Scan"),
    ("Hip Joint With Contrast", "CT Scan"),
    ("HRCT Chest Plain", "CT Scan"),
    ("HRCT Chest With Contrast (CECT)", "CT Scan"),
    ("HRCT TEMPORAL", "CT Scan"),
    ("HRCT TEMPORAL +COCHLEA 3D", "CT Scan"),
    ("Knee Joint", "CT Scan"),
    ("Knee Joint With Contrast", "CT Scan"),
    ("KUB", "CT Scan"),
    ("LEFT LOWER LIMB ANGIO", "CT Scan"),
    ("LEFT UPPER LIMB ANGIO", "CT Scan"),
    ("Lower Abdomen With Contrast", "CT Scan"),
    ("Lumbar Spine", "CT Scan"),
    ("Lumbo Sacral Spine", "CT Scan"),
    ("MH - CECT Abdomen", "CT Scan"),
    ("NCCT ABDOMEN", "CT Scan"),
    ("Neck", "CT Scan"),
    ("NECK + BRAIN ANGIO", "CT Scan"),
    ("NECK ANGIO", "CT Scan"),
    ("Neck With Contrast", "CT Scan"),
    ("Orbit", "CT Scan"),
    ("PALMONARY ANGIO", "CT Scan"),
    ("Pelvis", "CT Scan"),
    ("Pelvis With Contrast", "CT Scan"),
    ("RENAL ANGIO", "CT Scan"),
    ("RIGHT LOWER LIMB ANGIO", "CT Scan"),
    ("RIGHT UPPER LIMB ANGIO", "CT Scan"),
    ("Scan Cd", "CT Scan"),
    ("Scan Screening Charges", "CT Scan"),
    ("Shoulder Joint", "CT Scan"),
    ("Shoulder Joint With Contrast", "CT Scan"),
    ("SI JOINT", "CT Scan"),
    ("T M Joint", "CT Scan"),
    ("Test CT Scan", "CT Scan"),
    ("Thigh, Leg", "CT Scan"),
    ("Thigh, Leg With Contrast", "CT Scan"),
    ("Upper Abdomen Plain", "CT Scan"),
    ("Upper Abdomen With Contrast", "CT Scan"),
    ("UPPER LIMB ANGIO", "CT Scan"),
    ("Whole Abdome", "CT Scan"),
    ("Whole Abdomen With Contrast", "CT Scan"),
    ("Wrist Joint", "CT Scan"),
    ("Wrist Joint With Contrast", "CT Scan"),
    ("ECHO", "Echo"),
    ("ECHO Bed Side", "Echo"),
    ("TMT", "Echo"),
    ("Abdomen", "MRI"),
    ("Ankle Joint", "MRI"),
    ("Ankle Screening", "MRI"),
    ("ARM", "MRI"),
    ("BRAICHIAL PLEXUS", "MRI"),
    ("BRAIN + CISS + FIESTA", "MRI"),
    ("BRAIN + MRV (venogram)", "MRI"),
    ("Brain + Spectro +Contrast", "MRI"),
    ("Brain Angiogram", "MRI"),
    ("BRAIN SCREENING CHARGE", "MRI"),
    ("BRAIN WITH MRA", "MRI"),
    ("Breast", "MRI"),
    ("CERVICAL SPINE SCREENING", "MRI"),
    ("Cervical/Dorsal/Lumbar+Scrng 1 Spine", "MRI"),
    ("Cervical+Scrng Whole Spine", "MRI"),
    ("Chest", "MRI"),
    ("Dorsal+Scrng Whole Spine", "MRI"),
    ("Finger", "MRI"),
    ("Forearm", "MRI"),
    ("HAND", "MRI"),
    ("HIP + LUMBER SCREENING", "MRI"),
    ("HIP Screening", "MRI"),
    ("Humerus", "MRI"),
    ("IAC", "MRI"),
    ("Leg Plain", "MRI"),
    ("Liver (Mrcp)", "MRI"),
    ("Lumbar Sacral+Scrng Whole Spine", "MRI"),
    ("LUMBAR SPINE SCREENING", "MRI"),
    ("Lumbar+Scrng Whole Spine", "MRI"),
    ("LUMBER + SCREENING HIP", "MRI"),
    ("LUMBER PLEXUS", "MRI"),
    ("LUMBER SPINE", "MRI"),
    ("Lumbo-Sacral Spine", "MRI"),
    ("Mendible", "MRI"),
    ("MH -  MRI - SINGLE PART", "MRI"),
    ("MH - MRI", "MRI"),
    ("MH - MRI - WITH CONTRAST (SINGLE PART)", "MRI"),
    ("MH - MRI SCRNG - WHOLE SPINE", "MRI"),
    ("MRCP", "MRI"),
    ("MRI BRACHAIL PLEXUS", "MRI"),
    ("MRI Brain", "MRI"),
    ("MRI BRAIN + ANGIO + IC + AC", "MRI"),
    ("MRI BRAIN + ANGIO + VENO", "MRI"),
    ("MRI Brain + Epilepsy", "MRI"),
    ("MRI Brain Screening", "MRI"),
    ("MRI BRAIN WITH MRA + EXTRA CARNIAL NECK VESSELS", "MRI"),
    ("MRI BRAIN+ANGIO", "MRI"),
    ("MRI BRAIN+MRA+MRV (VENOGRAM+ANGIOGRAM)", "MRI"),
    ("MRI CERVICAL SPINE", "MRI"),
    ("MRI Cervical Spine Whole Spine Screening", "MRI"),
    ("MRI Contrast", "MRI"),
    ("MRI DORSAL SPINE", "MRI"),
    ("MRI ELBOW JOINT", "MRI"),
    ("MRI FACE", "MRI"),
    ("MRI FISTULOGRAM", "MRI"),
    ("MRI FOOT", "MRI"),
    ("MRI HIP JOINT", "MRI"),
    ("MRI KNEE JOINT", "MRI"),
    ("MRI LS Spine", "MRI"),
    ("MRI Lumbar Plexus", "MRI"),
    ("MRI NECK", "MRI"),
    ("MRI ORBITS", "MRI"),
    ("MRI PELVIS", "MRI"),
    ("MRI PNS", "MRI"),
    ("MRI SCRNG - CERVICAL SPINE", "MRI"),
    ("MRI SCRNG - DORSAL", "MRI"),
    ("MRI SCRNG - LUMBER SPINE", "MRI"),
    ("MRI SHOULDER JOINT", "MRI"),
    ("MRI THIGH", "MRI"),
    ("MRI TM JOINT", "MRI"),
    ("MRI VENOGRAM", "MRI"),
    ("MRI Whole Spine Screening", "MRI"),
    ("MRI WRIST JOINT", "MRI"),
    ("MRV", "MRI"),
    ("Neck Carotid Angio", "MRI"),
    ("ORBIT SCREENING", "MRI"),
    ("PROSTATE", "MRI"),
    ("Scrng Whole Spine", "MRI"),
    ("SCROTUM", "MRI"),
    ("SPECTRO", "MRI"),
    ("Thigh", "MRI"),
    ("Thorax", "MRI"),
    ("Tm Joint", "MRI"),
    ("Venogram", "MRI"),
    ("W S S", "MRI"),
    ("WHOLE SPINE SCREENING", "MRI"),
    ("WSS", "MRI"),
    ("COLOUR DOPPLER", "Sonography USG"),
    ("NT / NB Scan", "Sonography USG"),
    ("Skull", "Sonography USG"),
    ("USG B-SCAN EYE", "Sonography USG"),
    ("USG BED SIDE CHARGES", "Sonography USG"),
    ("USG BREAST", "Sonography USG"),
    ("USG CHEST", "Sonography USG"),
    ("USG KUB", "Sonography USG"),
    ("USG KUB & PROSTATE", "Sonography USG"),
    ("USG LOCAL LISION", "Sonography USG"),
    ("USG NECK-PARATHYROID", "Sonography USG"),
    ("USG NECK-THYROID", "Sonography USG"),
    ("USG OBSTETRICS & GYNAECOLOGY", "Sonography USG"),
    ("USG OVULATION STUDY", "Sonography USG"),
    ("USG PELVIS", "Sonography USG"),
    ("USG PROSTATE", "Sonography USG"),
    ("USG SCROTUM / TESTIS", "Sonography USG"),
    ("USG TARGET SCAN FOR CONGENITAL ANOMALY", "Sonography USG"),
    ("USG TFU NEONATAL BRAIN", "Sonography USG"),
    ("USG WHOLE ABDOMEN FEMALE", "Sonography USG"),
    ("USG WHOLE ABDOMEN MALE", "Sonography USG"),
    ("Abdomen AP", "X Ray"),
    ("Abdomen Lateral", "X Ray"),
    ("Abdomen Standing", "X Ray"),
    ("Ankle Joint AP/Lateral", "X Ray"),
    ("Barium Enema", "X Ray"),
    ("Barium Follow Through", "X Ray"),
    ("Barium Meal", "X Ray"),
    ("Barium Swallow", "X Ray"),
    ("Bedside Charge", "X Ray"),
    ("Both Knee Joint AP/Lateral", "X Ray"),
    ("Both Leg AP/Lateral", "X Ray"),
    ("Both Wrist AP/Lateral", "X Ray"),
    ("Cervical Spine AP", "X Ray"),
    ("Cervical Spine Extension", "X Ray"),
    ("Cervical Spine Flexion", "X Ray"),
    ("Cervical Spine Lateral", "X Ray"),
    ("Chest AP", "X Ray"),
    ("Chest Lateral", "X Ray"),
    ("Chest PA", "X Ray"),
    ("Clevicle AP", "X Ray"),
    ("Dental", "X Ray"),
    ("Dorsal Spine AP", "X Ray"),
    ("Dorsal Spine Lateral", "X Ray"),
    ("Dorso/Lumbar Extension", "X Ray"),
    ("Dorso/Lumbar Flexion", "X Ray"),
    ("Dorso/Lumbar Lateral", "X Ray"),
    ("Elbow Joint AP/Lateral", "X Ray"),
    ("Finger AP/Lateral", "X Ray"),
    ("Fistulogram", "X Ray"),
    ("Foot AP/Lateral", "X Ray"),
    ("Forearm AP/Lateral", "X Ray"),
    ("Hand AP/Lateral", "X Ray"),
    ("Heel - Calcanum Axial/Lateral", "X Ray"),
    ("Hip Joint AP", "X Ray"),
    ("Hip Joint Lateral", "X Ray"),
    ("IOPA", "X Ray"),
    ("IVP", "X Ray"),
    ("Knee Joint AP/Lateral", "X Ray"),
    ("KUB (Adult)", "X Ray"),
    ("KUB (Child)", "X Ray"),
    ("Leg AP/Lateral", "X Ray"),
    ("Lumbar Spine AP", "X Ray"),
    ("Lumbar Spine Lateral", "X Ray"),
    ("LUMBER AP", "X Ray"),
    ("M C U", "X Ray"),
    ("Mastoid", "X Ray"),
    ("Mendible Lateral Oblique", "X Ray"),
    ("Nose Bone", "X Ray"),
    ("OPG", "X Ray"),
    ("Pattela / Skyline", "X Ray"),
    ("Pelvis AP", "X Ray"),
    ("PNS", "X Ray"),
    ("Pns Water View", "X Ray"),
    ("R G U", "X Ray"),
    ("Sacrum - Coccyx AP", "X Ray"),
    ("Sacrum - Coccyx Lateral", "X Ray"),
    ("Scapula", "X Ray"),
    ("Shoulder AP - Axilary", "X Ray"),
    ("Sinogram", "X Ray"),
    ("Skull AP", "X Ray"),
    ("Skull Lateral", "X Ray"),
    ("Soft Tissue", "X Ray"),
    ("Thigh AP/Lateral", "X Ray"),
    ("Upper Arm AP/Lateral", "X Ray"),
    ("Wrist Joint AP/Lateral", "X Ray"),
    ("Zygomatic", "X Ray"),
];

async fn seed_has_radiology_services(pool: &mysql_async::Pool) -> SeedSection {
    let mut section = SeedSection {
        name: "radiology services (puru_has)".into(),
        created: 0,
        skipped: 0,
        errors: Vec::new(),
    };

    let mut conn = match pool.get_conn().await {
        Ok(c) => c,
        Err(e) => {
            section.errors.push(format!("connect: {}", e));
            return section;
        }
    };

    const RADIO_TYPE: u8 = 2; // ServiceType.RADIO

    for (name, s_class) in HAS_RADIOLOGY_SERVICES {
        // Stricter idempotency than seed_has_services: dedupe by
        // (name, s_class, type) so the same display name across modalities
        // (e.g. "Ankle Joint" under both CT Scan and MRI) all get inserted.
        // ID scheme mirrors HASService::getIdForNewService — max id of the
        // type + 1, falling back to ordinal * 1000 + 1 for the first row.
        // operation_status 1 = OperationStatus.ACTIVE.
        let result = conn
            .exec_drop(
                "INSERT INTO puru_has.service \
                 (id, name, s_class, type, internal, allowed_from_web, \
                  multiple_qty_allowed, operation_status, sub_service_present, \
                  for_primary_key, periodic, require_specialist, variable_name, \
                  variable_rate) \
                 SELECT x.next_id, ?, ?, ?, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0 \
                 FROM (\
                     SELECT GREATEST(\
                         COALESCE(MAX(id) + 1, 0), ? * 1000 + 1\
                     ) AS next_id \
                     FROM puru_has.service WHERE type = ?\
                 ) AS x \
                 WHERE NOT EXISTS (\
                     SELECT 1 FROM puru_has.service \
                     WHERE name = ? AND s_class = ? AND type = ?\
                 )",
                (
                    *name, *s_class, RADIO_TYPE, RADIO_TYPE, RADIO_TYPE,
                    *name, *s_class, RADIO_TYPE,
                ),
            )
            .await;
        match result {
            Ok(()) => {
                if conn.affected_rows() > 0 {
                    section.created += 1;
                } else {
                    section.skipped += 1;
                }
            }
            Err(e) => section
                .errors
                .push(format!("{} ({}): {}", name, s_class, e)),
        }
    }

    section
}

/// Entry point for user-triggered master-data seeding. Each boolean controls
/// one catalogue independently; pass `false` to skip a section. This function
/// is intentionally separate from `run_seed` so it never runs on first-run
/// install.
pub async fn run_master_data_seed(seed_radiology: bool) -> Result<SeedReport, NucleusError> {
    let config = config::load_config()?;
    let mut report = SeedReport::default();

    if seed_radiology {
        let pool = create_mysql_pool(&config);
        report
            .sections
            .push(seed_has_radiology_services(&pool).await);
        let _ = pool.disconnect().await;
    }

    Ok(report)
}
