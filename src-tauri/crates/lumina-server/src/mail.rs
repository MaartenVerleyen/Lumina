// Email for the server's warnings (disks.rs): an SMTP account set on the admin page, kept in <data_dir>/email.json,
// readable only by the server's user (it holds the account's password; never in the database, never sent back).
use serde::{Deserialize, Serialize};
use std::path::Path;

const FILE: &str = "email.json";

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(default)]
pub struct MailSettings {
    pub host: String,
    pub port: u16,
    // "tls" (port 465) or "starttls" (port 587)
    pub security: String,
    pub user: String,
    pub password: String,
    pub from: String,
    // One or more addresses, separated by commas
    pub to: String,
}

impl MailSettings {
    pub fn ready(&self) -> bool {
        !self.host.is_empty() && !self.from.is_empty() && !self.to.is_empty()
    }
}

// What the admin page sees: everything but the password
#[derive(Serialize)]
pub struct MailView {
    pub host: String,
    pub port: u16,
    pub security: String,
    pub user: String,
    pub has_password: bool,
    pub from: String,
    pub to: String,
}

pub fn load(data_dir: &Path) -> Option<MailSettings> {
    serde_json::from_str(&std::fs::read_to_string(data_dir.join(FILE)).ok()?).ok()
}

pub fn view(data_dir: &Path) -> MailView {
    let s = load(data_dir).unwrap_or_default();
    MailView { host: s.host, port: s.port, security: s.security, user: s.user, has_password: !s.password.is_empty(), from: s.from, to: s.to }
}

// `password`: None keeps the saved one
pub fn save(data_dir: &Path, mut settings: MailSettings, password: Option<String>) -> Result<(), String> {
    settings.password = match password {
        Some(p) => p,
        None => load(data_dir).map(|s| s.password).unwrap_or_default(),
    };
    if settings.port == 0 {
        settings.port = if settings.security == "tls" { 465 } else { 587 };
    }
    let path = data_dir.join(FILE);
    let part = data_dir.join("email.json.part");
    std::fs::write(&part, serde_json::to_string_pretty(&settings).map_err(|e| e.to_string())?).map_err(|e| format!("Can't save {}: {e}", path.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&part, std::fs::Permissions::from_mode(0o600));
    }
    std::fs::rename(&part, &path).map_err(|e| format!("Can't save {}: {e}", path.display()))
}

pub fn send(settings: &MailSettings, subject: &str, body: &str) -> Result<(), String> {
    use lettre::message::header::ContentType;
    use lettre::transport::smtp::authentication::Credentials;
    use lettre::{Message, SmtpTransport, Transport};
    let mut message = Message::builder()
        .from(settings.from.parse().map_err(|e| format!("The sender {} isn't an email address: {e}", settings.from))?)
        .subject(subject)
        .header(ContentType::TEXT_PLAIN);
    for to in settings.to.split(',').map(str::trim).filter(|t| !t.is_empty()) {
        message = message.to(to.parse().map_err(|e| format!("{to} isn't an email address: {e}"))?);
    }
    let message = message.body(body.to_string()).map_err(|e| e.to_string())?;
    let relay = if settings.security == "tls" { SmtpTransport::relay(&settings.host) } else { SmtpTransport::starttls_relay(&settings.host) };
    let mut transport = relay.map_err(|e| format!("Can't reach {}: {e}", settings.host))?.port(settings.port).timeout(Some(std::time::Duration::from_secs(30)));
    if !settings.user.is_empty() {
        transport = transport.credentials(Credentials::new(settings.user.clone(), settings.password.clone()));
    }
    transport.build().send(&message).map(|_| ()).map_err(|e| format!("The mail server refused it: {e}"))
}
