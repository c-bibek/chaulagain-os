// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! What each kind of NetworkManager VPN plugin can be told: a field per
//! vpn.data key, or per vpn.secrets key with its `-flags` entry in
//! vpn.data. The forms in Settings are drawn from these tables.

use std::collections::BTreeMap;

use danphe_base::i18n::format;

use super::text;
use super::types::{SECRET_AGENT_OWNED, SECRET_NOT_REQUIRED, SECRET_NOT_SAVED, SECRET_SYSTEM_OWNED};
use crate::i18n::tr;

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum Type {
    #[default]
    Text,
    /// A vpn.secrets key, kept as its storage choice says.
    Password,
    File,
    Choice,
    Bool,
    Number,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Choice {
    pub value: String,
    pub label: String,
}

fn choice(value: &str, label: String) -> Choice {
    Choice { value: value.to_owned(), label }
}

fn same(value: &str) -> Choice {
    Choice { value: value.to_owned(), label: value.to_owned() }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Field {
    pub key: String,
    pub label: String,
    pub kind: Type,
    /// Advanced fields sit behind "Show advanced options", grouped by section.
    pub advanced: bool,
    pub section: String,
    pub required: bool,
    pub placeholder: String,
    pub choices: Vec<Choice>,
    /// The value an absent key stands for: a Choice's default, a Number's
    /// placeholder.
    pub default_value: String,
    /// Shown only while another field has one of these values: "key=a|b".
    pub show_when: String,
    /// Bools: what is written for true (removed for false, unless
    /// false_value is set).
    pub true_value: String,
    pub false_value: String,
    /// Bools whose key says the opposite of the label, e.g. "nobsdcomp" for
    /// "BSD compression".
    pub inverted: bool,
    /// Bools that set other keys along with their own.
    pub also_set: BTreeMap<String, String>,
    /// Choices whose values are keys: the chosen one is set to "yes", the
    /// others removed.
    pub exclusive_keys: bool,
    /// Passwords the plugin can do without, as a storage choice.
    pub allow_not_required: bool,
    /// A legacy key some plugins keep next to the flags: save / ask / unused.
    pub legacy_type_key: String,
    pub minimum: i32,
    pub maximum: i32,
}

impl Default for Field {
    fn default() -> Self {
        Field {
            key: String::new(),
            label: String::new(),
            kind: Type::Text,
            advanced: false,
            section: String::new(),
            required: false,
            placeholder: String::new(),
            choices: Vec::new(),
            default_value: String::new(),
            show_when: String::new(),
            true_value: "yes".into(),
            false_value: String::new(),
            inverted: false,
            also_set: BTreeMap::new(),
            exclusive_keys: false,
            allow_not_required: false,
            legacy_type_key: String::new(),
            minimum: 0,
            maximum: 0,
        }
    }
}

/// A field with its value from a profile, as the form starts out: Bools in
/// `checked`, already turned round when inverted; passwords empty, with
/// `storage` set to their flags; a Choice's value from another editor added
/// to its choices as itself.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FormField {
    pub field: Field,
    pub value: String,
    pub checked: bool,
    pub storage: u32,
}

/// The form's values per key: text as typed, and "true" or "false" for Bools.
pub type Values = BTreeMap<String, String>;

// Builds one kind's table; the helpers keep each field to a line.
#[derive(Default)]
struct Table {
    fields: Vec<Field>,
    section: String,
    advanced: bool,
}

impl Table {
    fn add(&mut self, key: &str, label: String, kind: Type) -> &mut Field {
        self.fields.push(Field {
            key: key.to_owned(),
            label,
            kind,
            advanced: self.advanced,
            section: self.section.clone(),
            ..Field::default()
        });
        self.fields.last_mut().unwrap()
    }

    fn text(&mut self, key: &str, label: String) -> &mut Field {
        self.add(key, label, Type::Text)
    }

    fn file(&mut self, key: &str, label: String) -> &mut Field {
        self.add(key, label, Type::File)
    }

    fn flag(&mut self, key: &str, label: String) -> &mut Field {
        self.add(key, label, Type::Bool)
    }

    fn password(&mut self, key: &str, label: String, allow_not_required: bool) -> &mut Field {
        let field = self.add(key, label, Type::Password);
        field.allow_not_required = allow_not_required;
        field
    }

    fn number(&mut self, key: &str, label: String, minimum: i32, maximum: i32, default_value: &str) -> &mut Field {
        let field = self.add(key, label, Type::Number);
        field.minimum = minimum;
        field.maximum = maximum;
        field.default_value = default_value.to_owned();
        field.placeholder = default_value.to_owned();
        field
    }

    fn choice(&mut self, key: &str, label: String, choices: Vec<Choice>, default_value: &str) -> &mut Field {
        let field = self.add(key, label, Type::Choice);
        field.choices = choices;
        field.default_value = default_value.to_owned();
        field
    }

    fn last(&mut self) -> &mut Field {
        self.fields.last_mut().unwrap()
    }

    // The PPP options the pppd-based plugins share.
    fn ppp(&mut self, authentication: bool) {
        self.section = tr("Authentication methods");
        if authentication {
            for (key, label) in [("refuse-pap", "PAP"), ("refuse-chap", "CHAP"), ("refuse-mschap", "MSCHAP"), ("refuse-mschapv2", "MSCHAPv2"), ("refuse-eap", "EAP")] {
                self.flag(key, label.to_owned()).inverted = true;
            }
        }
        self.section = tr("Encryption and compression");
        self.choice(
            "require-mppe",
            tr("Point-to-point encryption"),
            vec![
                choice("", tr("Not required")),
                choice("require-mppe", tr("Any")),
                choice("require-mppe-128", tr("128-bit")),
                choice("require-mppe-40", tr("40-bit")),
            ],
            "",
        )
        .exclusive_keys = true;
        self.flag("mppe-stateful", tr("Stateful encryption"));
        self.flag("nobsdcomp", tr("BSD compression")).inverted = true;
        self.flag("nodeflate", tr("Deflate compression")).inverted = true;
        self.flag("no-vj-comp", tr("TCP header compression")).inverted = true;
        self.section = tr("Link");
        let echo = self.flag("lcp-echo-interval", tr("Send PPP echo packets"));
        echo.true_value = "30".into();
        echo.also_set.insert("lcp-echo-failure".into(), "5".into());
    }
}

fn tls_versions() -> Vec<Choice> {
    vec![choice("", tr("Default")), same("1.0"), same("1.1"), same("1.2"), same("1.3")]
}

fn dh_groups(default_label: String, extra: &[&str]) -> Vec<Choice> {
    let mut choices = vec![choice("", default_label)];
    choices.extend(extra.iter().map(|value| same(value)));
    for group in ["dh1", "dh2", "dh5", "dh14", "dh15", "dh16", "dh17", "dh18"] {
        choices.push(choice(group, format(&tr("DH group {number}"), &[("number", &group[2..])])));
    }
    choices
}

fn openvpn() -> Table {
    let mut t = Table::default();
    t.text("remote", tr("Server")).required = true;
    // TRANSLATORS: keep "host[:port[:proto]]" as it is; it is the syntax the field takes.
    t.last().placeholder = tr("host[:port[:proto]], several separated by commas");
    t.choice(
        "connection-type",
        tr("Sign in with"),
        vec![
            choice("password", tr("User name and password")),
            choice("tls", tr("Certificates")),
            choice("password-tls", tr("User name, password and certificates")),
            choice("static-key", tr("Static key")),
        ],
        "tls",
    );
    let with_password = "connection-type=password|password-tls";
    let with_certificates = "connection-type=tls|password-tls";
    t.text("username", tr("User name")).show_when = with_password.into();
    t.password("password", tr("Password"), true).show_when = with_password.into();
    t.file("ca", tr("CA certificate")).show_when = "connection-type=tls|password|password-tls".into();
    t.file("cert", tr("User certificate")).show_when = with_certificates.into();
    t.file("key", tr("Private key")).show_when = with_certificates.into();
    t.password("cert-pass", tr("Private key password"), true).show_when = with_certificates.into();
    t.file("static-key", tr("Static key")).show_when = "connection-type=static-key".into();
    t.choice("static-key-direction", tr("Key direction"), vec![choice("", tr("None")), same("0"), same("1")], "").show_when =
        "connection-type=static-key".into();
    t.text("remote-ip", tr("Remote IP address")).show_when = "connection-type=static-key".into();
    t.text("local-ip", tr("Local IP address")).show_when = "connection-type=static-key".into();

    t.advanced = true;
    t.section = tr("General");
    t.number("port", tr("Port"), 1, 65535, "1194");
    t.flag("proto-tcp", tr("Use TCP"));
    t.choice("dev-type", tr("Device type"), vec![choice("", tr("Automatic")), choice("tun", "TUN".into()), choice("tap", "TAP".into())], "");
    t.text("dev", tr("Device name"));
    t.number("tunnel-mtu", tr("Tunnel MTU"), 1, 65535, "1500");
    t.number("fragment-size", tr("UDP fragment size"), 1, 65535, "1300");
    t.flag("mssfix", tr("Restrict TCP maximum segment size"));
    t.choice(
        "mtu-disc",
        tr("Path MTU discovery"),
        vec![choice("", tr("Default")), choice("no", tr("Never")), choice("maybe", tr("When possible")), choice("yes", tr("Always"))],
        "",
    );
    t.number("reneg-seconds", tr("Renegotiate every (seconds)"), 0, 604800, "0");
    t.choice(
        "compress",
        tr("Compression"),
        vec![
            choice("", tr("None")),
            choice("lzo", "LZO".into()),
            choice("lz4", "LZ4".into()),
            choice("lz4-v2", "LZ4 v2".into()),
            choice("yes", tr("Automatic")),
        ],
        "",
    );
    t.choice(
        "allow-compression",
        tr("Allow compression"),
        vec![choice("", tr("Default")), choice("asym", tr("Incoming only")), choice("yes", tr("Both ways")), choice("no", tr("No"))],
        "",
    );
    t.flag("remote-random", tr("Pick servers at random"));
    t.flag("remote-random-hostname", tr("Randomise server host names"));
    t.flag("allow-pull-fqdn", tr("Allow pulled host names"));
    t.flag("tun-ipv6", tr("IPv6 inside the tunnel"));
    t.flag("float", tr("Accept the server from any address"));
    t.flag("push-peer-info", tr("Send client details to the server"));
    t.number("ping", tr("Ping every (seconds)"), 1, 65535, "30");
    t.number("ping-exit", tr("Exit without a ping after (seconds)"), 1, 65535, "30");
    t.number("ping-restart", tr("Restart without a ping after (seconds)"), 1, 65535, "30");
    t.number("connect-timeout", tr("Connection timeout (seconds)"), 1, 65535, "120");
    t.number("max-routes", tr("Maximum routes"), 1, 65535, "100");

    t.section = tr("Security");
    t.text("cipher", tr("Cipher")).placeholder = tr("Default");
    t.text("data-ciphers", tr("Data ciphers")).placeholder = tr("Default");
    t.text("data-ciphers-fallback", tr("Data cipher fallback")).placeholder = tr("Default");
    t.flag("ncp-disable", tr("Disable cipher negotiation"));
    let mut hmac = vec![choice("", tr("Default")), choice("none", tr("None"))];
    hmac.extend(["MD5", "SHA1", "SHA224", "SHA256", "SHA384", "SHA512", "RIPEMD160", "RSA-MD4"].into_iter().map(same));
    t.choice("auth", tr("HMAC authentication"), hmac, "");
    t.number("keysize", tr("Key size (bits)"), 1, 65535, "128");
    t.file("crl-verify-file", tr("Revocation list file"));
    t.file("crl-verify-dir", tr("Revocation list directory"));

    t.section = "TLS".into();
    t.text("verify-x509-name", tr("Server certificate name"));
    // TRANSLATORS: keep the "name:", "subject:" and "name-prefix:" prefixes as they are.
    t.last().placeholder = tr("name:vpn.example.com, subject:… or name-prefix:…");
    let usage = || vec![choice("", tr("Not checked")), choice("server", tr("Server")), choice("client", tr("Client"))];
    t.choice("remote-cert-tls", tr("Server certificate usage"), usage(), "");
    t.choice("ns-cert-type", tr("Netscape certificate type"), usage(), "");
    t.file("ta", tr("TLS authentication key"));
    t.choice("ta-dir", tr("TLS key direction"), vec![choice("", tr("None")), same("0"), same("1")], "");
    t.file("tls-crypt", tr("TLS encryption key"));
    t.file("tls-crypt-v2", tr("TLS encryption key (v2)"));
    t.file("extra-certs", tr("Extra certificates"));
    t.text("tls-cipher", tr("TLS cipher")).placeholder = tr("Default");
    t.choice("tls-version-min", tr("Minimum TLS version"), tls_versions(), "");
    t.flag("tls-version-min-or-highest", tr("Or the highest the server supports"));
    t.choice("tls-version-max", tr("Maximum TLS version"), tls_versions(), "");

    t.section = tr("Proxy");
    t.choice("proxy-type", tr("Proxy"), vec![choice("", tr("None")), choice("http", "HTTP".into()), choice("socks", "SOCKS".into())], "");
    let with_proxy = "proxy-type=http|socks";
    t.text("proxy-server", tr("Proxy server")).show_when = with_proxy.into();
    t.number("proxy-port", tr("Proxy port"), 1, 65535, "").show_when = with_proxy.into();
    t.flag("proxy-retry", tr("Retry indefinitely")).show_when = with_proxy.into();
    t.text("http-proxy-username", tr("Proxy user name")).show_when = "proxy-type=http".into();
    t.password("http-proxy-password", tr("Proxy password"), true).show_when = "proxy-type=http".into();
    t
}

fn vpnc() -> Table {
    let mut t = Table::default();
    t.text("IPSec gateway", tr("Server")).required = true;
    t.text("IPSec ID", tr("Group name")).required = true;
    t.text("Xauth username", tr("User name"));
    t.password("Xauth password", tr("Password"), true).legacy_type_key = "xauth-password-type".into();
    t.password("IPSec secret", tr("Group password"), true).legacy_type_key = "ipsec-secret-type".into();
    t.flag("IKE Authmode", tr("Hybrid authentication")).true_value = "hybrid".into();
    t.file("CA-File", tr("CA certificate")).show_when = "IKE Authmode=hybrid".into();

    t.advanced = true;
    t.section = tr("General");
    t.text("Domain", tr("Domain"));
    t.choice(
        "Vendor",
        tr("Vendor"),
        vec![choice("", "Cisco".into()), choice("netscreen", "Netscreen".into()), choice("fortigate", "Fortigate".into())],
        "",
    );
    t.text("Application Version", tr("Application version"));
    t.number("Interface MTU", tr("Interface MTU"), 1200, 12000, "");
    t.section = tr("Security");
    t.flag("Enable Single DES", tr("Weak encryption (single DES)"));
    t.flag("Enable no encryption", tr("No encryption"));
    t.flag("Enable weak authentication", tr("Weak authentication"));
    t.flag("Enable weak encryption", tr("Weak encryption"));
    t.choice(
        "NAT Traversal Mode",
        tr("NAT traversal"),
        vec![
            choice("", tr("NAT-T when detected")),
            choice("force-natt", tr("NAT-T always")),
            choice("cisco-udp", "Cisco UDP".into()),
            choice("none", tr("Off")),
        ],
        "",
    );
    t.choice("IKE DH Group", tr("IKE DH group"), dh_groups(format(&tr("DH group {number}"), &[("number", "2")]), &[]), "");
    t.choice("Perfect Forward Secrecy", tr("Perfect forward secrecy"), dh_groups(tr("As the server says"), &["nopfs"]), "");
    t.number("Local Port", tr("Local port"), 0, 65535, "0");
    t.number("DPD idle timeout (our side)", tr("Dead peer detection (seconds, 0 is off)"), 0, 86400, "90");
    t
}

fn l2tp() -> Table {
    let mut t = Table::default();
    t.text("gateway", tr("Server")).required = true;
    t.choice("user-auth-type", tr("Sign in with"), vec![choice("", tr("User name and password")), choice("tls", tr("Certificates"))], "");
    let with_password = "user-auth-type=";
    let with_certificates = "user-auth-type=tls";
    t.text("user", tr("User name")).show_when = with_password.into();
    t.password("password", tr("Password"), true).show_when = with_password.into();
    t.text("domain", tr("NT domain")).show_when = with_password.into();
    t.file("user-ca", tr("CA certificate")).show_when = with_certificates.into();
    t.file("user-cert", tr("User certificate")).show_when = with_certificates.into();
    t.file("user-key", tr("Private key")).show_when = with_certificates.into();
    t.password("user-certpass", tr("Private key password"), true).show_when = with_certificates.into();

    t.advanced = true;
    t.section = "IPsec".into();
    t.flag("ipsec-enabled", tr("IPsec tunnel to the server"));
    let with_ipsec = "ipsec-enabled=yes";
    t.text("ipsec-remote-id", tr("Server identity")).show_when = with_ipsec.into();
    t.choice("machine-auth-type", tr("Machine authentication"), vec![choice("", tr("Pre-shared key")), choice("tls", tr("Certificates"))], "")
        .show_when = with_ipsec.into();
    t.password("ipsec-psk", tr("Pre-shared key"), true).show_when = "machine-auth-type=".into();
    t.file("machine-ca", tr("Machine CA certificate")).show_when = "machine-auth-type=tls".into();
    t.file("machine-cert", tr("Machine certificate")).show_when = "machine-auth-type=tls".into();
    t.file("machine-key", tr("Machine private key")).show_when = "machine-auth-type=tls".into();
    t.password("machine-certpass", tr("Machine key password"), true).show_when = "machine-auth-type=tls".into();
    t.text("ipsec-ike", tr("Phase 1 algorithms")).show_when = with_ipsec.into();
    t.text("ipsec-esp", tr("Phase 2 algorithms")).show_when = with_ipsec.into();
    t.number("ipsec-ikelifetime", tr("Phase 1 lifetime (seconds)"), 0, 1000000, "").show_when = with_ipsec.into();
    t.number("ipsec-salifetime", tr("Phase 2 lifetime (seconds)"), 0, 1000000, "").show_when = with_ipsec.into();
    t.flag("ipsec-forceencaps", tr("Force UDP encapsulation")).show_when = with_ipsec.into();
    t.flag("ipsec-ipcomp", tr("IP compression")).show_when = with_ipsec.into();
    t.flag("ipsec-ikev2", tr("Use IKEv2")).show_when = with_ipsec.into();
    t.flag("ipsec-pfs", tr("Disable perfect forward secrecy")).show_when = with_ipsec.into();
    t.last().true_value = "no".into();
    t.ppp(true);
    t.section = tr("Link");
    t.number("mtu", "MTU".into(), 575, 1500, "1400");
    t.number("mru", "MRU".into(), 575, 1500, "1400");
    t.number("mrru", tr("Multilink MRRU"), 1500, 4500, "");
    t.flag("ephemeral-port", tr("Use a random source port"));
    t
}

fn pptp() -> Table {
    let mut t = Table::default();
    t.text("gateway", tr("Server")).required = true;
    t.text("user", tr("User name"));
    t.password("password", tr("Password"), true);
    t.text("domain", tr("NT domain"));
    t.advanced = true;
    t.ppp(true);
    t.number("unit", tr("PPP unit number"), 0, 65535, "");
    t
}

fn sstp() -> Table {
    let mut t = Table::default();
    t.text("gateway", tr("Server")).required = true;
    t.last().placeholder = "host[:port]".into();
    t.choice("connection-type", tr("Sign in with"), vec![choice("", tr("User name and password")), choice("tls", tr("Certificates"))], "");
    let with_password = "connection-type=";
    let with_certificates = "connection-type=tls";
    t.text("user", tr("User name")).show_when = with_password.into();
    t.password("password", tr("Password"), true).show_when = with_password.into();
    t.text("domain", tr("NT domain")).show_when = with_password.into();
    t.file("tls-ca-cert", tr("CA certificate")).show_when = with_certificates.into();
    t.file("tls-user-cert", tr("User certificate")).show_when = with_certificates.into();
    t.file("tls-user-key", tr("Private key")).show_when = with_certificates.into();
    t.password("tls-user-key-secret", tr("Private key password"), true).show_when = with_certificates.into();

    t.advanced = true;
    t.section = tr("Certificates");
    t.file("ca-cert", tr("Server CA certificate"));
    t.file("crl-file", tr("Revocation list"));
    t.flag("ignore-cert-warn", tr("Ignore certificate warnings"));
    t.flag("tls-ext", tr("TLS hostname extension")).false_value = "no".into();
    t.last().default_value = "yes".into();
    t.section = "TLS".into();
    t.text("tls-identity", tr("Identity"));
    t.choice(
        "tls-verify-method",
        tr("Verify the server name by"),
        vec![
            choice("", tr("Default")),
            choice("none", tr("Nothing")),
            choice("subject", tr("Subject")),
            choice("name", tr("Name")),
            choice("suffix", tr("Name suffix")),
        ],
        "",
    );
    t.text("tls-remotename", tr("Expected server name"));
    t.flag("tls-verify-key-usage", tr("Check key usage"));
    t.choice("tls-max-version", tr("Maximum TLS version"), tls_versions(), "");
    t.ppp(true);
    for field in &mut t.fields {
        if field.key == "refuse-pap" || field.key == "refuse-chap" {
            field.default_value = "yes".into();
        }
    }
    t.section = tr("Link");
    t.number("unit", tr("PPP unit number"), 0, 65535, "");
    t.number("mtu", "MTU".into(), 1, 65535, "");
    t.section = tr("Proxy");
    t.text("proxy-server", tr("Proxy server"));
    t.number("proxy-port", tr("Proxy port"), 1, 65535, "");
    t.text("proxy-user", tr("Proxy user name"));
    t.password("proxy-password", tr("Proxy password"), true);
    t
}

fn strongswan() -> Table {
    let mut t = Table::default();
    t.text("address", tr("Server")).required = true;
    t.file("certificate", tr("Server CA certificate"));
    t.text("remote-identity", tr("Server identity"));
    t.choice(
        "method",
        tr("Sign in with"),
        vec![
            choice("eap", tr("User name and password (EAP)")),
            choice("psk", tr("Pre-shared key")),
            choice("cert", tr("Certificate")),
            choice("eap-tls", tr("Certificate (EAP-TLS)")),
            choice("key", tr("Certificate and private key")),
            choice("agent", tr("Certificate and SSH agent")),
            choice("smartcard", tr("Smart card")),
        ],
        "eap",
    );
    t.text("user", tr("User name")).show_when = "method=eap|psk".into();
    t.choice(
        "cert-source",
        tr("Certificate from"),
        vec![choice("", tr("A file")), choice("agent", tr("The SSH agent")), choice("smartcard", tr("A smart card"))],
        "",
    )
    .show_when = "method=cert|eap-tls".into();
    t.file("usercert", tr("User certificate")).show_when = "method=cert|eap-tls|key|agent".into();
    t.file("userkey", tr("Private key")).show_when = "method=cert|eap-tls|key".into();
    t.password("password", tr("Password"), true).show_when = "method=eap|psk|cert|eap-tls|key|smartcard".into();
    t.text("local-identity", tr("Client identity"));
    t.advanced = true;
    t.section = tr("Options");
    t.number("server-port", tr("Server port"), 1, 65535, "500");
    t.flag("virtual", tr("Request an inner IP address"));
    t.flag("encap", tr("Enforce UDP encapsulation"));
    t.flag("ipcomp", tr("IP compression"));
    t.flag("proposal", tr("Custom algorithm proposals"));
    t.text("ike", tr("IKE proposal")).show_when = "proposal=yes".into();
    t.text("esp", tr("ESP proposal")).show_when = "proposal=yes".into();
    t.text("local-ts", tr("Local traffic selectors"));
    t.text("remote-ts", tr("Remote traffic selectors"));
    t
}

fn libreswan() -> Table {
    let mut t = Table::default();
    t.text("right", tr("Server")).required = true;
    t.choice(
        "ikev2",
        tr("Sign in with"),
        vec![choice("", tr("Group password and user name (IKEv1)")), choice("insist", tr("Certificate (IKEv2)"))],
        "",
    );
    let xauth = "ikev2=";
    let certificate = "ikev2=insist";
    t.text("leftid", tr("Group name")).show_when = xauth.into();
    let group = t.password("pskvalue", tr("Group password"), true);
    group.show_when = xauth.into();
    group.legacy_type_key = "pskinputmodes".into();
    t.text("leftxauthusername", tr("User name")).show_when = xauth.into();
    let user = t.password("xauthpassword", tr("Password"), true);
    user.show_when = xauth.into();
    user.legacy_type_key = "xauthpasswordinputmodes".into();
    t.text("leftcert", tr("Certificate name")).show_when = certificate.into();
    t.text("rightid", tr("Server identity"));
    t.advanced = true;
    t.section = tr("Security");
    t.text("ike", tr("Phase 1 algorithms"));
    t.text("esp", tr("Phase 2 algorithms"));
    t.text("ikelifetime", tr("Phase 1 lifetime"));
    t.text("salifetime", tr("Phase 2 lifetime"));
    t.flag("rekey", tr("Disable rekeying")).true_value = "no".into();
    t.flag("pfs", tr("Disable perfect forward secrecy")).true_value = "no".into();
    t.choice(
        "authby",
        tr("Authenticate by"),
        vec![
            choice("", tr("Default")),
            choice("secret", tr("Pre-shared key")),
            choice("rsasig", tr("RSA signature")),
            choice("null", tr("None")),
        ],
        "",
    );
    t.section = tr("Networks");
    t.text("Domain", tr("Domain"));
    t.text("leftsubnet", tr("Local subnet"));
    t.text("rightsubnet", tr("Remote subnet"));
    t.flag("narrowing", tr("Allow narrowing"));
    t.flag("mobike", tr("Mobility (MOBIKE)"));
    t.flag("leftmodecfgclient", tr("Don't ask the server for an address")).true_value = "no".into();
    t.choice("fragmentation", tr("IKE fragmentation"), vec![choice("", tr("Default")), choice("no", tr("Off")), choice("force", tr("Forced"))], "");
    t.text("ipsec-interface", tr("IPsec interface"));
    t.section = tr("Dead peer detection");
    t.number("dpddelay", tr("Delay (seconds)"), 0, 86400, "");
    t.number("dpdtimeout", tr("Timeout (seconds)"), 0, 86400, "");
    t.choice(
        "dpdaction",
        tr("Action"),
        vec![choice("", tr("Default")), choice("hold", tr("Hold")), choice("clear", tr("Clear")), choice("restart", tr("Restart"))],
        "",
    );
    t.section = tr("Certificates");
    t.text("rightcert", tr("Server certificate"));
    t.text("rightca", tr("Server CA"));
    t.choice(
        "leftsendcert",
        tr("Send the certificate"),
        vec![choice("", tr("Default")), choice("always", tr("Always")), choice("ifasked", tr("If asked")), choice("never", tr("Never"))],
        "",
    );
    t.flag("require-id-on-certificate", tr("Accept certificates without the identity")).true_value = "no".into();
    t
}

fn fortisslvpn() -> Table {
    let mut t = Table::default();
    t.text("gateway", tr("Server")).required = true;
    t.text("user", tr("User name"));
    t.password("password", tr("Password"), true);
    t.file("ca", tr("CA certificate"));
    t.file("cert", tr("User certificate"));
    t.file("key", tr("Private key"));
    t.advanced = true;
    t.section = tr("Options");
    t.text("trusted-cert", tr("Trusted certificate fingerprint"));
    t.text("realm", tr("Realm"));
    t.flag("otp-flags", tr("Ask for a one-time password")).true_value = SECRET_NOT_SAVED.to_string();
    t.flag("2fa-flags", tr("Two-factor authentication")).true_value = SECRET_AGENT_OWNED.to_string();
    t
}

fn ssh() -> Table {
    let mut t = Table::default();
    t.text("remote", tr("Server")).required = true;
    t.choice(
        "auth-type",
        tr("Sign in with"),
        vec![choice("", tr("The SSH agent")), choice("password", tr("Password")), choice("key", tr("Key file"))],
        "",
    );
    t.password("password", tr("Password"), true).show_when = "auth-type=password".into();
    t.file("key-file", tr("Key file")).show_when = "auth-type=key".into();
    t.text("remote-ip", tr("Remote IP address")).required = true;
    t.text("local-ip", tr("Local IP address")).required = true;
    t.text("netmask", tr("Netmask")).required = true;
    t.flag("ip-6", tr("IPv6 addresses too"));
    t.text("remote-ip-6", tr("Remote IPv6 address")).show_when = "ip-6=yes".into();
    t.text("local-ip-6", tr("Local IPv6 address")).show_when = "ip-6=yes".into();
    t.text("netmask-6", tr("IPv6 prefix")).show_when = "ip-6=yes".into();
    t.advanced = true;
    t.section = tr("Options");
    t.number("port", tr("Port"), 1, 65535, "22");
    t.number("tunnel-mtu", tr("Tunnel MTU"), 1, 65535, "1500");
    t.text("remote-username", tr("Remote user name")).placeholder = "root".into();
    t.number("remote-dev", tr("Remote device number"), 0, 255, "100");
    t.flag("tap-dev", tr("TAP device"));
    t.flag("no-default-route", tr("No default route"));
    t.text("extra-opts", tr("Extra SSH options"));
    t
}

fn iodine() -> Table {
    let mut t = Table::default();
    t.text("topdomain", tr("Tunnel domain")).required = true;
    t.text("nameserver", tr("Name server"));
    t.password("password", tr("Password"), false);
    t.advanced = true;
    t.section = tr("Options");
    t.number("fragsize", tr("Fragment size"), 0, 65535, "");
    t
}

fn openconnect() -> Table {
    let mut t = Table::default();
    t.choice(
        "protocol",
        tr("Protocol"),
        vec![
            choice("", tr("Cisco AnyConnect or openconnect")),
            choice("nc", "Juniper Network Connect".into()),
            choice("gp", "Palo Alto GlobalProtect".into()),
            choice("pulse", "Pulse Connect Secure".into()),
            choice("f5", "F5 BIG-IP".into()),
            choice("fortinet", "Fortinet SSL VPN".into()),
            choice("array", "Array Networks".into()),
        ],
        "",
    );
    t.text("gateway", tr("Server")).required = true;
    t.file("cacert", tr("CA certificate"));
    t.file("usercert", tr("User certificate"));
    t.file("userkey", tr("Private key"));
    t.advanced = true;
    t.section = tr("Options");
    t.text("proxy", tr("Proxy"));
    // TRANSLATORS: keep "http://" and "socks://" as they are.
    t.last().placeholder = tr("http://… or socks://…");
    t.text("useragent", tr("User agent"));
    t.choice(
        "reported_os",
        tr("Reported operating system"),
        vec![
            choice("", tr("Default")),
            choice("linux", "Linux".into()),
            choice("linux-64", tr("Linux 64-bit")),
            choice("win", "Windows".into()),
            choice("mac-intel", "Mac".into()),
            choice("android", "Android".into()),
            choice("apple-ios", "iOS".into()),
        ],
        "",
    );
    t.flag("disable_udp", tr("Disable UDP (DTLS)"));
    t.flag("prevent_invalid_cert", tr("Refuse invalid server certificates"));
    t.flag("pem_passphrase_fsid", tr("Private key passphrase from the file system ID"));
    t.section = tr("Trojan");
    t.flag("enable_csd_trojan", tr("Run the server's compliance script"));
    t.file("csd_wrapper", tr("Wrapper script")).show_when = "enable_csd_trojan=yes".into();
    t.section = tr("Machine certificate");
    t.file("mcacert", tr("Machine certificate"));
    t.file("mcakey", tr("Machine private key"));
    t.section = tr("Software token");
    t.choice(
        "stoken_source",
        tr("Token"),
        vec![
            choice("", tr("None")),
            choice("stokenrc", tr("RSA SecurID from ~/.stokenrc")),
            choice("manual", "RSA SecurID".into()),
            choice("totp", "TOTP".into()),
            choice("hotp", "HOTP".into()),
            choice("yubioath", "Yubikey OATH".into()),
        ],
        "",
    );
    t.password("stoken_string", tr("Token secret"), false).show_when = "stoken_source=manual|totp|hotp|yubioath".into();
    t
}

fn table(kind: &str) -> Option<Table> {
    Some(match kind {
        "openvpn" => openvpn(),
        "openconnect" => openconnect(),
        "vpnc" => vpnc(),
        "l2tp" => l2tp(),
        "pptp" => pptp(),
        "sstp" => sstp(),
        "strongswan" => strongswan(),
        "libreswan" => libreswan(),
        "fortisslvpn" => fortisslvpn(),
        "ssh" => ssh(),
        "iodine" => iodine(),
        _ => return None,
    })
}

// Text is true unless empty, "0" or "false" in any case.
fn to_bool(value: &str) -> bool {
    !value.is_empty() && value != "0" && text::lower(value) != "false"
}

fn legacy_type(flags: u32) -> &'static str {
    if flags & SECRET_NOT_REQUIRED != 0 {
        "unused"
    } else if flags & SECRET_NOT_SAVED != 0 {
        "ask"
    } else {
        "save"
    }
}

/// Whether the field's condition holds for these values.
pub fn shown(field: &Field, fields: &[Field], values: &Values) -> bool {
    if field.show_when.is_empty() {
        return true;
    }
    let (key, accepted) = match field.show_when.split_once('=') {
        Some((key, accepted)) => (key, accepted),
        None => (field.show_when.as_str(), ""),
    };
    let mut value = String::new();
    if let Some(other) = fields.iter().find(|other| other.key == key) {
        let raw = values.get(key);
        value = if other.kind == Type::Bool {
            if raw.is_some_and(|raw| to_bool(raw)) != other.inverted { other.true_value.clone() } else { other.false_value.clone() }
        } else {
            raw.cloned().unwrap_or_else(|| other.default_value.clone())
        };
    }
    // "key=" accepts the empty value.
    accepted.split('|').any(|option| option == value)
}

/// Every kind a form exists for, in the order the Add VPN list shows them;
/// "wireguard" has its own form and isn't here.
pub fn kinds() -> Vec<String> {
    ["openvpn", "openconnect", "vpnc", "l2tp", "pptp", "sstp", "strongswan", "libreswan", "fortisslvpn", "ssh", "iodine"]
        .into_iter()
        .map(str::to_owned)
        .collect()
}

pub fn fields(kind: &str) -> Vec<Field> {
    table(kind).map(|table| table.fields).unwrap_or_default()
}

/// Where the plugin's reader and writer can take a file from and to, as
/// nmcli's import and export do: name filters like "*.ovpn", empty when the
/// plugin has none.
pub fn import_patterns(kind: &str) -> Vec<String> {
    let patterns: &[&str] = match kind {
        "openvpn" => &["*.ovpn", "*.conf"],
        "vpnc" => &["*.pcf"],
        "l2tp" | "openconnect" | "libreswan" => &["*.conf"],
        _ => &[],
    };
    patterns.iter().map(|p| p.to_string()).collect()
}

pub fn exportable(kind: &str) -> bool {
    !import_patterns(kind).is_empty()
}

// strtoul as the C library reads it: leading digits, 0 without any.
fn leading_unsigned(text: &str) -> u32 {
    let trimmed = text.trim_start_matches(text::is_space);
    let (negative, digits) = match trimmed.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, trimmed.strip_prefix('+').unwrap_or(trimmed)),
    };
    let digits: String = digits.chars().take_while(char::is_ascii_digit).collect();
    let value = digits.parse::<u64>().unwrap_or(if digits.is_empty() { 0 } else { u64::MAX });
    let value = if negative { value.wrapping_neg() } else { value };
    value as u32
}

pub fn form_fields(kind: &str, data: &BTreeMap<String, String>) -> Vec<FormField> {
    let value_of = |key: &str| data.get(key).cloned().unwrap_or_default();
    let mut list = Vec::new();
    for field in fields(kind) {
        let mut item = FormField { field: field.clone(), ..FormField::default() };
        let stored = value_of(&field.key);
        match field.kind {
            Type::Bool => {
                let on = if field.exclusive_keys {
                    false
                } else if stored.is_empty() {
                    field.default_value == field.true_value
                } else {
                    stored == field.true_value
                };
                item.checked = on != field.inverted;
            }
            Type::Choice => {
                let mut value = if stored.is_empty() { field.default_value.clone() } else { stored };
                if field.exclusive_keys {
                    value.clear();
                    for choice in &field.choices {
                        if !choice.value.is_empty() && value_of(&choice.value) == "yes" {
                            value = choice.value.clone();
                        }
                    }
                }
                // A value from another editor stays as it is, shown as itself.
                if !field.choices.iter().any(|choice| choice.value == value) {
                    item.field.choices.push(same(&value));
                }
                item.value = value;
            }
            Type::Password => {
                let flags = value_of(&format!("{}-flags", field.key));
                item.storage = if flags.is_empty() { SECRET_AGENT_OWNED } else { leading_unsigned(&flags) };
            }
            _ => item.value = stored,
        }
        list.push(item);
    }
    list
}

fn missing_message(field: &Field) -> String {
    match field.key.as_str() {
        "remote" | "gateway" | "IPSec gateway" | "address" | "right" => tr("Enter the server."),
        "IPSec ID" => tr("Enter the group name."),
        "remote-ip" => tr("Enter the remote IP address."),
        "local-ip" => tr("Enter the local IP address."),
        "netmask" => tr("Enter the netmask."),
        "topdomain" => tr("Enter the tunnel domain."),
        _ => format(&tr("Fill in “{field}”."), &[("field", &field.label)]),
    }
}

/// vpn.data and vpn.secrets after the form's values are written over the
/// existing ones; keys the form doesn't know stay. `storage` holds the
/// flags chosen per password, `secrets` the passwords typed, which with
/// `shared` set are system-owned rather than this user's. Err with the
/// message when a required field is empty or a number is out of range.
pub fn apply(
    kind: &str,
    values: &Values,
    storage: &BTreeMap<String, u32>,
    secrets: &BTreeMap<String, String>,
    shared: bool,
    data: &mut BTreeMap<String, String>,
    vpn_secrets: &mut BTreeMap<String, String>,
) -> Result<(), String> {
    let fields = fields(kind);
    if fields.is_empty() {
        return Err(tr("This kind of VPN can't be set up by hand."));
    }
    for field in &fields {
        // A hidden field keeps what the profile has, as the editors leave it
        // alone too.
        if !shown(field, &fields, values) {
            continue;
        }
        let value = values.get(&field.key).cloned().unwrap_or_default();
        let trimmed = text::trimmed(&value);
        let mut plain = false;
        match field.kind {
            Type::Bool => {
                let on = to_bool(&value) != field.inverted;
                let written = if field.default_value.is_empty() {
                    on
                } else {
                    (if on { &field.true_value } else { &field.false_value }) != &field.default_value
                };
                if on {
                    data.insert(field.key.clone(), field.true_value.clone());
                } else if !field.false_value.is_empty() && written {
                    data.insert(field.key.clone(), field.false_value.clone());
                } else {
                    data.remove(&field.key);
                }
                for (key, also) in &field.also_set {
                    if on {
                        data.insert(key.clone(), also.clone());
                    } else {
                        data.remove(key);
                    }
                }
            }
            Type::Choice => {
                if field.exclusive_keys {
                    for choice in &field.choices {
                        if !choice.value.is_empty() {
                            data.remove(&choice.value);
                        }
                    }
                    if !trimmed.is_empty() {
                        data.insert(trimmed.clone(), "yes".into());
                    }
                } else if trimmed.is_empty() || trimmed == field.default_value {
                    data.remove(&field.key);
                } else {
                    data.insert(field.key.clone(), trimmed.clone());
                }
            }
            Type::Password => {
                let flags = storage.get(&field.key).copied().unwrap_or(if shared { SECRET_SYSTEM_OWNED } else { SECRET_AGENT_OWNED });
                data.insert(format!("{}-flags", field.key), flags.to_string());
                if !field.legacy_type_key.is_empty() {
                    data.insert(field.legacy_type_key.clone(), legacy_type(flags).into());
                }
                if flags & (SECRET_NOT_SAVED | SECRET_NOT_REQUIRED) != 0 {
                    vpn_secrets.remove(&field.key);
                } else if let Some(typed) = secrets.get(&field.key).filter(|typed| !typed.is_empty()) {
                    vpn_secrets.insert(field.key.clone(), typed.clone());
                }
            }
            Type::Number => {
                if !trimmed.is_empty() {
                    let number = trimmed.parse::<i64>().ok().filter(|n| *n >= i64::from(i32::MIN) && *n <= i64::from(i32::MAX));
                    let in_range = |n: i64| !(field.maximum > field.minimum && (n < i64::from(field.minimum) || n > i64::from(field.maximum)));
                    if !number.is_some_and(in_range) {
                        return Err(format(
                            &tr("{field} must be a number from {minimum} to {maximum}."),
                            &[("field", &field.label), ("minimum", &field.minimum.to_string()), ("maximum", &field.maximum.to_string())],
                        ));
                    }
                }
                plain = true;
            }
            _ => plain = true,
        }
        if plain {
            if trimmed.is_empty() && field.required {
                return Err(missing_message(field));
            }
            if trimmed.is_empty() {
                data.remove(&field.key);
            } else {
                data.insert(field.key.clone(), trimmed);
            }
        }
    }
    Ok(())
}
