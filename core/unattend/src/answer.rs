// Copyright 2026 The Perpendiculars Authors
// SPDX-License-Identifier: Apache-2.0

//! `autounattend.xml` for Windows 11 ARM64.

use base64::Engine as _;
use std::fmt::Write as _;

/// Windows 11 editions on Microsoft's consumer ARM64 ISO, by image name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Edition {
    Home,
    HomeN,
    Pro,
    ProN,
    Education,
    EducationN,
    ProEducation,
    ProForWorkstations,
}

impl Edition {
    pub const ALL: [Edition; 8] = [
        Edition::Home,
        Edition::HomeN,
        Edition::Pro,
        Edition::ProN,
        Edition::Education,
        Edition::EducationN,
        Edition::ProEducation,
        Edition::ProForWorkstations,
    ];

    /// The `/IMAGE/NAME` of this edition inside `install.wim`.
    pub fn image_name(self) -> &'static str {
        match self {
            Edition::Home => "Windows 11 Home",
            Edition::HomeN => "Windows 11 Home N",
            Edition::Pro => "Windows 11 Pro",
            Edition::ProN => "Windows 11 Pro N",
            Edition::Education => "Windows 11 Education",
            Edition::EducationN => "Windows 11 Education N",
            Edition::ProEducation => "Windows 11 Pro Education",
            Edition::ProForWorkstations => "Windows 11 Pro for Workstations",
        }
    }

    /// Short name used on the command line ("pro", "home-n", ...).
    pub fn slug(self) -> &'static str {
        match self {
            Edition::Home => "home",
            Edition::HomeN => "home-n",
            Edition::Pro => "pro",
            Edition::ProN => "pro-n",
            Edition::Education => "education",
            Edition::EducationN => "education-n",
            Edition::ProEducation => "pro-education",
            Edition::ProForWorkstations => "pro-workstations",
        }
    }

    /// Microsoft's generic install key for this edition (its "default
    /// key"): Setup installs the edition with it and asks for no key, and
    /// Windows stays unactivated until the user enters their own in
    /// Settings > System > Activation. It is no licence and activates
    /// nothing. Used when the user gives no key, because Setup in build
    /// 26300 stops at the product-key page otherwise (the M4 report, item
    /// 5; the owner's decision, 10 December 2026).
    pub fn generic_install_key(self) -> &'static str {
        match self {
            Edition::Home => "YTMG3-N6DKC-DKB77-7M9GH-8HVX7",
            Edition::HomeN => "4CPRK-NM3K3-X6XXQ-RXX86-WXCHW",
            Edition::Pro => "VK7JG-NPHTM-C97JM-9MPGT-3V66T",
            Edition::ProN => "2B87N-8KFHP-DKV6R-Y2C8J-PKCKT",
            Edition::Education => "YNMGQ-8RYV3-4PGQ3-C8XTP-7CFBY",
            Edition::EducationN => "84NGF-MHBT6-FXBX8-QWJK7-DRR8H",
            Edition::ProEducation => "8PTT6-RNW4C-6V7J2-C2D3X-MHBPB",
            Edition::ProForWorkstations => "DXG7C-N36C4-C4HTG-X4T3X-2YV77",
        }
    }

    pub fn from_slug(s: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|e| e.slug().eq_ignore_ascii_case(s))
    }
}

/// A Windows product key, `XXXXX-XXXXX-XXXXX-XXXXX-XXXXX`.
#[derive(Clone, PartialEq, Eq)]
pub struct ProductKey(String);

impl ProductKey {
    pub fn parse(text: &str) -> Result<Self, AnswerError> {
        let key = text.trim().to_ascii_uppercase();
        let groups: Vec<&str> = key.split('-').collect();
        let ok = groups.len() == 5
            && groups
                .iter()
                .all(|g| g.len() == 5 && g.chars().all(|c| c.is_ascii_alphanumeric()));
        if ok {
            Ok(Self(key))
        } else {
            Err(AnswerError::InvalidProductKey)
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for ProductKey {
    // Never print keys in logs or debug output.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "ProductKey(*****-…-{})", &self.0[24..])
    }
}

#[derive(Clone)]
pub struct LocalAccount {
    pub name: String,
    pub password: String,
}

impl std::fmt::Debug for LocalAccount {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LocalAccount")
            .field("name", &self.name)
            .field("password", &"<hidden>")
            .finish()
    }
}

/// Language and keyboard settings, as language tags (`en-US`, `de-DE`) or
/// Windows input-locale ids (`0409:00000409`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Locale {
    pub ui_language: String,
    pub input_locale: String,
    pub system_locale: String,
    pub user_locale: String,
}

impl Locale {
    /// Same tag for everything, e.g. `Locale::uniform("en-GB")`.
    pub fn uniform(tag: &str) -> Self {
        Self {
            ui_language: tag.into(),
            input_locale: tag.into(),
            system_locale: tag.into(),
            user_locale: tag.into(),
        }
    }
}

/// Picks Windows' display language from those the installer carries:
/// `wanted` itself, else one with the same language (en-AU → en-GB or
/// en-US), else the installer's first. Setup asks for the language when
/// the answer file names one the installer lacks.
pub fn display_language(wanted: &str, available: &[String]) -> Option<String> {
    let primary = |t: &str| t.split('-').next().unwrap_or("").to_ascii_lowercase();
    available
        .iter()
        .find(|a| a.eq_ignore_ascii_case(wanted))
        .or_else(|| available.iter().find(|a| primary(a) == primary(wanted)))
        .or_else(|| available.first())
        .cloned()
}

impl Default for Locale {
    fn default() -> Self {
        Self::uniform("en-US")
    }
}

#[derive(Debug, Clone)]
pub struct UnattendOptions {
    pub edition: Edition,
    /// `None`: Windows installs with the edition's generic install key
    /// ([`Edition::generic_install_key`]) and stays unactivated; the user
    /// activates later in Settings.
    pub product_key: Option<ProductKey>,
    pub account: LocalAccount,
    pub computer_name: String,
    pub locale: Locale,
    /// Windows time zone id, e.g. "W. Europe Standard Time". `None` lets
    /// Windows decide.
    pub time_zone: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AnswerError {
    #[error("product key must look like XXXXX-XXXXX-XXXXX-XXXXX-XXXXX")]
    InvalidProductKey,
    #[error(
        "account name must be 1–20 characters and cannot contain \" / \\ [ ] : ; | = , + * ? < > @"
    )]
    InvalidAccountName,
    #[error("account name \"{0}\" is reserved by Windows")]
    ReservedAccountName(String),
    #[error("computer name must be 1–15 letters, digits or '-', and not only digits")]
    InvalidComputerName,
    #[error("locale \"{0}\" is not a language tag like en-US")]
    InvalidLocale(String),
}

/// Drive letters the first-logon command searches for the setup disc.
const SETUP_DRIVE_LETTERS: &str = "D E F G H I J K L M N O P Q R S T U V W X Y Z";

/// Path of the first-logon script on the setup disc (see [`crate::media`]).
pub const SETUP_SCRIPT: &str = r"perp\setup.cmd";

impl UnattendOptions {
    pub fn validate(&self) -> Result<(), AnswerError> {
        validate_account_name(&self.account.name)?;
        validate_computer_name(&self.computer_name)?;
        for tag in [
            &self.locale.ui_language,
            &self.locale.input_locale,
            &self.locale.system_locale,
            &self.locale.user_locale,
        ] {
            validate_locale(tag)?;
        }
        Ok(())
    }

    /// Renders `autounattend.xml`.
    pub fn to_xml(&self) -> Result<String, AnswerError> {
        self.validate()?;
        let c = |name: &str| {
            format!(
                r#"<component name="{name}" processorArchitecture="arm64" publicKeyToken="31bf3856ad364e35" language="neutral" versionScope="nonSxS">"#
            )
        };
        let locale = &self.locale;
        let mut x = String::new();
        let w = &mut x;

        w.push_str(concat!(
            "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n",
            "<!-- Generated by Perpendiculars. Windows 11 ARM64 unattended setup. -->\n",
            "<unattend xmlns=\"urn:schemas-microsoft-com:unattend\" ",
            "xmlns:wcm=\"http://schemas.microsoft.com/WMIConfig/2002/State\" ",
            "xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\">\n",
        ));

        // windowsPE: language, disk layout, image, EULA, key.
        w.push_str("  <settings pass=\"windowsPE\">\n");
        let _ = writeln!(w, "    {}", c("Microsoft-Windows-International-Core-WinPE"));
        let _ = writeln!(
            w,
            "      <SetupUILanguage><UILanguage>{}</UILanguage></SetupUILanguage>",
            esc(&locale.ui_language)
        );
        write_locales(w, locale, "      ");
        w.push_str("    </component>\n");
        let _ = writeln!(w, "    {}", c("Microsoft-Windows-Setup"));
        // Setup refuses a PC without Secure Boot. On Apple silicon the VM
        // starts with QEMU's own firmware, which has none, until ours stops
        // hanging under Hypervisor.framework (docs/HANDOFF.md, "The
        // blocker"); Microsoft's LabConfig switch lets Setup carry on. With
        // our firmware Secure Boot is on and the check passes anyway.
        w.push_str(concat!(
            "      <RunSynchronous>\n",
            "        <RunSynchronousCommand wcm:action=\"add\">\n",
            "          <Order>1</Order>\n",
            "          <Description>Install on firmware without Secure Boot</Description>\n",
            "          <Path>reg.exe add HKLM\\SYSTEM\\Setup\\LabConfig /v BypassSecureBootCheck /t REG_DWORD /d 1 /f</Path>\n",
            "        </RunSynchronousCommand>\n",
            "      </RunSynchronous>\n",
            "      <DiskConfiguration>\n",
            "        <Disk wcm:action=\"add\">\n",
            "          <DiskID>0</DiskID>\n",
            "          <WillWipeDisk>true</WillWipeDisk>\n",
            "          <CreatePartitions>\n",
            "            <CreatePartition wcm:action=\"add\"><Order>1</Order><Type>EFI</Type><Size>300</Size></CreatePartition>\n",
            "            <CreatePartition wcm:action=\"add\"><Order>2</Order><Type>MSR</Type><Size>16</Size></CreatePartition>\n",
            "            <CreatePartition wcm:action=\"add\"><Order>3</Order><Type>Primary</Type><Extend>true</Extend></CreatePartition>\n",
            "          </CreatePartitions>\n",
            "          <ModifyPartitions>\n",
            "            <ModifyPartition wcm:action=\"add\"><Order>1</Order><PartitionID>1</PartitionID><Label>System</Label><Format>FAT32</Format></ModifyPartition>\n",
            "            <ModifyPartition wcm:action=\"add\"><Order>2</Order><PartitionID>2</PartitionID></ModifyPartition>\n",
            "            <ModifyPartition wcm:action=\"add\"><Order>3</Order><PartitionID>3</PartitionID><Label>Windows</Label><Letter>C</Letter><Format>NTFS</Format></ModifyPartition>\n",
            "          </ModifyPartitions>\n",
            "        </Disk>\n",
            "      </DiskConfiguration>\n",
            "      <ImageInstall>\n",
            "        <OSImage>\n",
            "          <InstallFrom>\n",
        ));
        let _ = writeln!(
            w,
            "            <MetaData wcm:action=\"add\"><Key>/IMAGE/NAME</Key><Value>{}</Value></MetaData>",
            esc(self.edition.image_name())
        );
        w.push_str(concat!(
            "          </InstallFrom>\n",
            "          <InstallTo><DiskID>0</DiskID><PartitionID>3</PartitionID></InstallTo>\n",
            "        </OSImage>\n",
            "      </ImageInstall>\n",
            "      <UserData>\n",
            "        <AcceptEula>true</AcceptEula>\n",
            "        <ProductKey>\n",
        ));
        let key = self
            .product_key
            .as_ref()
            .map_or(self.edition.generic_install_key(), ProductKey::as_str);
        let _ = writeln!(w, "          <Key>{}</Key>", esc(key));
        w.push_str(concat!(
            "          <WillShowUI>OnError</WillShowUI>\n",
            "        </ProductKey>\n",
            "      </UserData>\n",
            "    </component>\n",
            "  </settings>\n",
        ));

        // specialize: computer name, time zone, allow setup without network.
        w.push_str("  <settings pass=\"specialize\">\n");
        let _ = writeln!(w, "    {}", c("Microsoft-Windows-Shell-Setup"));
        let _ = writeln!(
            w,
            "      <ComputerName>{}</ComputerName>",
            esc(&self.computer_name)
        );
        if let Some(tz) = &self.time_zone {
            let _ = writeln!(w, "      <TimeZone>{}</TimeZone>", esc(tz));
        }
        w.push_str("    </component>\n");
        let _ = writeln!(w, "    {}", c("Microsoft-Windows-Deployment"));
        w.push_str(concat!(
            "      <RunSynchronous>\n",
            "        <RunSynchronousCommand wcm:action=\"add\">\n",
            "          <Order>1</Order>\n",
            "          <Description>Allow setup to finish without a network connection</Description>\n",
            "          <Path>reg.exe add \"HKLM\\SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\OOBE\" /v BypassNRO /t REG_DWORD /d 1 /f</Path>\n",
            "        </RunSynchronousCommand>\n",
            "      </RunSynchronous>\n",
            "    </component>\n",
            "  </settings>\n",
        ));

        // oobeSystem: skip OOBE pages, local account, log on once, run setup.
        w.push_str("  <settings pass=\"oobeSystem\">\n");
        let _ = writeln!(w, "    {}", c("Microsoft-Windows-International-Core"));
        write_locales(w, locale, "      ");
        w.push_str("    </component>\n");
        let _ = writeln!(w, "    {}", c("Microsoft-Windows-Shell-Setup"));
        w.push_str(concat!(
            "      <OOBE>\n",
            "        <HideEULAPage>true</HideEULAPage>\n",
            "        <HideOEMRegistrationScreen>true</HideOEMRegistrationScreen>\n",
            "        <HideOnlineAccountScreens>true</HideOnlineAccountScreens>\n",
            "        <HideWirelessSetupInOOBE>true</HideWirelessSetupInOOBE>\n",
            "        <ProtectYourPC>3</ProtectYourPC>\n",
            "      </OOBE>\n",
            "      <UserAccounts>\n",
            "        <LocalAccounts>\n",
            "          <LocalAccount wcm:action=\"add\">\n",
        ));
        let name = esc(&self.account.name);
        let password = encode_password(&self.account.password, "Password");
        let _ = writeln!(w, "            <Name>{name}</Name>");
        let _ = writeln!(w, "            <DisplayName>{name}</DisplayName>");
        w.push_str("            <Group>Administrators</Group>\n");
        let _ = writeln!(
            w,
            "            <Password><Value>{password}</Value><PlainText>false</PlainText></Password>"
        );
        w.push_str(concat!(
            "          </LocalAccount>\n",
            "        </LocalAccounts>\n",
            "      </UserAccounts>\n",
            "      <AutoLogon>\n",
            "        <Enabled>true</Enabled>\n",
            "        <LogonCount>1</LogonCount>\n",
        ));
        let _ = writeln!(w, "        <Username>{name}</Username>");
        let _ = writeln!(
            w,
            "        <Password><Value>{password}</Value><PlainText>false</PlainText></Password>"
        );
        w.push_str(concat!(
            "      </AutoLogon>\n",
            "      <FirstLogonCommands>\n",
            "        <SynchronousCommand wcm:action=\"add\">\n",
            "          <Order>1</Order>\n",
            "          <Description>Perpendiculars setup: drivers, guest tools, power settings</Description>\n",
        ));
        let _ = writeln!(
            w,
            "          <CommandLine>cmd.exe /c for %d in ({SETUP_DRIVE_LETTERS}) do @if exist %d:\\{SETUP_SCRIPT} call %d:\\{SETUP_SCRIPT}</CommandLine>"
        );
        w.push_str(concat!(
            "        </SynchronousCommand>\n",
            "      </FirstLogonCommands>\n",
            "    </component>\n",
            "  </settings>\n",
            "</unattend>\n",
        ));
        Ok(x)
    }
}

fn write_locales(w: &mut String, l: &Locale, indent: &str) {
    let _ = writeln!(
        w,
        "{indent}<InputLocale>{}</InputLocale>",
        esc(&l.input_locale)
    );
    let _ = writeln!(
        w,
        "{indent}<SystemLocale>{}</SystemLocale>",
        esc(&l.system_locale)
    );
    let _ = writeln!(
        w,
        "{indent}<UILanguage>{}</UILanguage>",
        esc(&l.ui_language)
    );
    let _ = writeln!(
        w,
        "{indent}<UserLocale>{}</UserLocale>",
        esc(&l.user_locale)
    );
}

/// Windows unattend password encoding: base64 of UTF-16LE(password + suffix),
/// where the suffix is the element name ("Password", "AdministratorPassword").
/// This hides the password from casual reading; it is not encryption.
pub fn encode_password(password: &str, suffix: &str) -> String {
    let bytes: Vec<u8> = password
        .encode_utf16()
        .chain(suffix.encode_utf16())
        .flat_map(|u| u.to_le_bytes())
        .collect();
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

fn esc(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            c => out.push(c),
        }
    }
    out
}

pub fn validate_account_name(name: &str) -> Result<(), AnswerError> {
    const FORBIDDEN: &str = "\"/\\[]:;|=,+*?<>@";
    let len = name.chars().count();
    if len == 0
        || len > 20
        || name.trim() != name
        || name.ends_with('.')
        || name
            .chars()
            .any(|c| c.is_control() || FORBIDDEN.contains(c))
    {
        return Err(AnswerError::InvalidAccountName);
    }
    const RESERVED: [&str; 6] = [
        "administrator",
        "guest",
        "defaultaccount",
        "system",
        "user",
        "wdagutilityaccount",
    ];
    if RESERVED.contains(&name.to_ascii_lowercase().as_str()) {
        return Err(AnswerError::ReservedAccountName(name.to_string()));
    }
    Ok(())
}

pub fn validate_computer_name(name: &str) -> Result<(), AnswerError> {
    let ok = !name.is_empty()
        && name.len() <= 15
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
        && !name.chars().all(|c| c.is_ascii_digit())
        && !name.starts_with('-')
        && !name.ends_with('-');
    if ok {
        Ok(())
    } else {
        Err(AnswerError::InvalidComputerName)
    }
}

/// Builds a valid Windows computer name from a VM name ("Windows 11" → "WINDOWS-11").
pub fn computer_name_from(vm_name: &str) -> String {
    let mut name: String = vm_name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_uppercase()
            } else {
                '-'
            }
        })
        .collect();
    while name.contains("--") {
        name = name.replace("--", "-");
    }
    let mut name = name.trim_matches('-').to_string();
    name.truncate(15);
    let name = name.trim_end_matches('-').to_string();
    if validate_computer_name(&name).is_ok() {
        name
    } else {
        "PERPENDICULARS".to_string()
    }
}

fn validate_locale(tag: &str) -> Result<(), AnswerError> {
    // Language tag (en-US, zh-Hans-CN) or input locale id (0409:00000409).
    let is_tag = tag
        .split('-')
        .all(|p| !p.is_empty() && p.len() <= 8 && p.chars().all(|c| c.is_ascii_alphanumeric()))
        && tag.chars().next().is_some_and(|c| c.is_ascii_alphabetic());
    let is_id = tag.split_once(':').is_some_and(|(a, b)| {
        a.len() == 4 && b.len() == 8 && a.chars().chain(b.chars()).all(|c| c.is_ascii_hexdigit())
    });
    if is_tag || is_id {
        Ok(())
    } else {
        Err(AnswerError::InvalidLocale(tag.to_string()))
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn display_language_comes_from_the_installer() {
        let en_us = vec!["en-US".to_string()];
        // Windows has no en-AU display language; the ISO's English is used.
        assert_eq!(display_language("en-AU", &en_us).as_deref(), Some("en-US"));
        assert_eq!(display_language("en-us", &en_us).as_deref(), Some("en-US"));
        let several = vec![
            "fr-FR".to_string(),
            "en-GB".to_string(),
            "en-US".to_string(),
        ];
        assert_eq!(
            display_language("en-US", &several).as_deref(),
            Some("en-US")
        );
        assert_eq!(
            display_language("en-AU", &several).as_deref(),
            Some("en-GB")
        );
        assert_eq!(
            display_language("de-DE", &several).as_deref(),
            Some("fr-FR")
        );
        assert_eq!(display_language("en-AU", &[]), None);
    }

    use super::*;
    use quick_xml::Reader;
    use quick_xml::events::Event;

    fn options() -> UnattendOptions {
        UnattendOptions {
            edition: Edition::Pro,
            product_key: None,
            account: LocalAccount {
                name: "Ada".into(),
                password: "p<&>\"ss".into(),
            },
            computer_name: "WINDOWS-11".into(),
            locale: Locale::default(),
            time_zone: None,
        }
    }

    /// Returns the text of every element whose path ends with `suffix`.
    fn texts(xml: &str, suffix: &str) -> Vec<String> {
        let mut reader = Reader::from_str(xml);
        let mut path: Vec<String> = Vec::new();
        let mut found = Vec::new();
        loop {
            match reader.read_event().expect("well-formed XML") {
                Event::Start(e) => {
                    path.push(String::from_utf8_lossy(e.name().as_ref()).into_owned())
                }
                Event::End(_) => {
                    path.pop();
                }
                Event::Text(t) => {
                    if path.join("/").ends_with(suffix) {
                        found.push(t.decode().unwrap().into_owned());
                    }
                }
                Event::Eof => break,
                _ => {}
            }
        }
        assert!(path.is_empty(), "unbalanced XML");
        found
    }

    #[test]
    fn generates_well_formed_arm64_answer_file() {
        let xml = options().to_xml().unwrap();
        assert!(!xml.contains("amd64"));
        assert_eq!(xml.matches("processorArchitecture=\"arm64\"").count(), 6);
        assert_eq!(texts(&xml, "MetaData/Value"), vec!["Windows 11 Pro"]);
        assert_eq!(texts(&xml, "LocalAccount/Name"), vec!["Ada"]);
        assert_eq!(texts(&xml, "ComputerName"), vec!["WINDOWS-11"]);
        // Setup goes on without Secure Boot (QEMU's firmware on Apple silicon).
        let commands = texts(&xml, "RunSynchronousCommand/Path");
        assert!(
            commands
                .iter()
                .any(|c| c.contains("LabConfig") && c.contains("BypassSecureBootCheck"))
        );
        // No key given: Pro's generic install key, so Setup asks nothing.
        assert_eq!(
            texts(&xml, "ProductKey/Key"),
            vec!["VK7JG-NPHTM-C97JM-9MPGT-3V66T"]
        );
        assert_eq!(texts(&xml, "AutoLogon/LogonCount"), vec!["1"]);
        let cmd = texts(&xml, "SynchronousCommand/CommandLine");
        assert_eq!(cmd.len(), 1);
        assert!(cmd[0].contains(r"%d:\perp\setup.cmd"));
        // The password never appears in plain text.
        assert!(!xml.contains("p<&>"));
        assert!(!xml.contains("p&lt;&amp;"));
    }

    #[test]
    fn every_edition_has_a_generic_install_key() {
        let mut keys = Vec::new();
        for e in Edition::ALL {
            let key = e.generic_install_key();
            assert_eq!(ProductKey::parse(key).unwrap().as_str(), key, "{e:?}");
            let mut o = options();
            o.edition = e;
            assert_eq!(texts(&o.to_xml().unwrap(), "ProductKey/Key"), vec![key]);
            keys.push(key);
        }
        keys.sort();
        keys.dedup();
        assert_eq!(keys.len(), Edition::ALL.len());
    }

    #[test]
    fn includes_key_and_time_zone_when_given() {
        let mut o = options();
        o.product_key = Some(ProductKey::parse("abcde-12345-fghij-67890-klmno").unwrap());
        o.time_zone = Some("W. Europe Standard Time".into());
        let xml = o.to_xml().unwrap();
        assert_eq!(
            texts(&xml, "ProductKey/Key"),
            vec!["ABCDE-12345-FGHIJ-67890-KLMNO"]
        );
        assert_eq!(texts(&xml, "TimeZone"), vec!["W. Europe Standard Time"]);
    }

    #[test]
    fn password_encoding_matches_windows() {
        // Known value: Windows SIM encodes the empty password as "Password" in UTF-16LE.
        assert_eq!(encode_password("", "Password"), "UABhAHMAcwB3AG8AcgBkAA==");
        assert_eq!(encode_password("a", "Password"), "YQBQAGEAcwBzAHcAbwByAGQA");
    }

    #[test]
    fn product_keys() {
        assert!(ProductKey::parse("AAAAA-BBBBB-CCCCC-DDDDD-EEEEE").is_ok());
        assert!(ProductKey::parse("AAAAA-BBBBB-CCCCC-DDDDD").is_err());
        assert!(ProductKey::parse("AAAAA-BBBBB-CCCCC-DDDDD-EEEE!").is_err());
        let k = ProductKey::parse("AAAAA-BBBBB-CCCCC-DDDDD-EEEEE").unwrap();
        assert!(!format!("{k:?}").contains("AAAAA"));
    }

    #[test]
    fn names() {
        assert!(validate_account_name("Ada Lovelace").is_ok());
        assert!(validate_account_name("").is_err());
        assert!(validate_account_name("a@b").is_err());
        assert!(validate_account_name("x".repeat(21).as_str()).is_err());
        assert!(matches!(
            validate_account_name("Administrator"),
            Err(AnswerError::ReservedAccountName(_))
        ));
        assert_eq!(computer_name_from("Windows 11"), "WINDOWS-11");
        assert_eq!(computer_name_from("my  work -- vm (arm)"), "MY-WORK-VM-ARM");
        assert_eq!(
            computer_name_from("a very long virtual machine name"),
            "A-VERY-LONG-VIR"
        );
        assert_eq!(computer_name_from("1234"), "PERPENDICULARS");
        assert_eq!(computer_name_from("..."), "PERPENDICULARS");
    }

    #[test]
    fn locales() {
        assert!(validate_locale("en-US").is_ok());
        assert!(validate_locale("zh-Hans-CN").is_ok());
        assert!(validate_locale("0409:00000409").is_ok());
        assert!(validate_locale("en_US").is_err());
        assert!(validate_locale("").is_err());
        let mut o = options();
        o.locale.input_locale = "bad<".into();
        assert!(o.to_xml().is_err());
    }

    #[test]
    fn editions_round_trip() {
        for e in Edition::ALL {
            assert_eq!(Edition::from_slug(e.slug()), Some(e));
        }
        assert_eq!(Edition::from_slug("PRO"), Some(Edition::Pro));
        assert_eq!(Edition::from_slug("enterprise"), None);
    }
}
