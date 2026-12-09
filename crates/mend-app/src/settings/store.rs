use std::cell::RefCell;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use mend_core::settings::{self, Loaded, Settings};
use mend_core::user_words;

use crate::login_item::{self, Login};

pub trait Store: Send {
    fn report(&self) -> Loaded {
        Loaded {
            settings: self.settings(),
            ..Loaded::default()
        }
    }
    fn settings(&self) -> Settings;
    fn save(&self, settings: &Settings) -> Result<Vec<String>, String>;
    fn words(&self) -> Vec<String>;
    fn add_word(&self, word: &str) -> Result<bool, String>;
    fn remove_word(&self, word: &str) -> Result<bool, String>;
    fn login_supported(&self) -> bool;
    fn login(&self) -> Result<Login, String>;
    fn set_login(&self, on: bool) -> Result<(), String>;
    fn folder(&self) -> Option<PathBuf>;
}

pub struct Disk;

impl Store for Disk {
    fn report(&self) -> Loaded {
        let Some(path) = settings::default_path() else {
            return Loaded {
                settings: Settings::default(),
                warnings: Vec::new(),
                error: Some("could not find your settings folder".to_string()),
            };
        };
        match settings::load_report(&path) {
            Ok(loaded) => loaded,
            Err(error) => Loaded {
                settings: Settings::default(),
                warnings: Vec::new(),
                error: Some(error.to_string()),
            },
        }
    }

    fn settings(&self) -> Settings {
        self.report().settings
    }

    fn save(&self, settings: &Settings) -> Result<Vec<String>, String> {
        let Some(path) = settings::default_path() else {
            return Err("Could not find your settings folder".to_string());
        };
        settings::save_report(&path, settings).map_err(|error| error.to_string())
    }

    fn words(&self) -> Vec<String> {
        user_words::default_path()
            .map(|path| user_words::load(&path))
            .transpose()
            .ok()
            .flatten()
            .unwrap_or_default()
    }

    fn add_word(&self, word: &str) -> Result<bool, String> {
        let Some(path) = user_words::default_path() else {
            return Err("Could not find your words file".to_string());
        };
        user_words::add(&path, word).map_err(|error| error.to_string())
    }

    fn remove_word(&self, word: &str) -> Result<bool, String> {
        let Some(path) = user_words::default_path() else {
            return Err("Could not find your words file".to_string());
        };
        user_words::remove(&path, word).map_err(|error| error.to_string())
    }

    fn login_supported(&self) -> bool {
        login_item::supported()
    }

    fn login(&self) -> Result<Login, String> {
        login_item::login()
    }

    fn set_login(&self, on: bool) -> Result<(), String> {
        login_item::set(on)
    }

    fn folder(&self) -> Option<PathBuf> {
        settings::default_path().and_then(|path| path.parent().map(PathBuf::from))
    }
}

#[derive(Clone, Default)]
pub struct LoginSwitch(Arc<Mutex<Option<Login>>>);

impl LoginSwitch {
    pub fn on() -> Self {
        LoginSwitch::of(Some(Login {
            on: true,
            note: None,
        }))
    }

    pub fn unsupported() -> Self {
        LoginSwitch::of(None)
    }

    fn of(login: Option<Login>) -> Self {
        LoginSwitch(Arc::new(Mutex::new(login)))
    }

    pub fn set(&self, login: Option<Login>) {
        if let Ok(mut slot) = self.0.lock() {
            *slot = login;
        }
    }

    pub fn get(&self) -> Option<Login> {
        self.0.lock().ok().and_then(|slot| slot.clone())
    }
}

pub struct Memory {
    loaded: RefCell<Loaded>,
    save_notes: RefCell<Vec<String>>,
    words: RefCell<Vec<String>>,
    login: LoginSwitch,
    folder: Option<PathBuf>,
    fail_save: RefCell<Option<String>>,
    fail_login: RefCell<Option<String>>,
}

impl Memory {
    pub fn new(settings: Settings, words: Vec<String>) -> Self {
        Memory {
            loaded: RefCell::new(Loaded {
                settings,
                warnings: Vec::new(),
                error: None,
            }),
            save_notes: RefCell::new(Vec::new()),
            words: RefCell::new(words),
            login: LoginSwitch::on(),
            folder: Some(PathBuf::from("/home/user/.config/mend")),
            fail_save: RefCell::new(None),
            fail_login: RefCell::new(None),
        }
    }

    pub fn login_switch(&self) -> LoginSwitch {
        self.login.clone()
    }

    pub fn without_login(mut self) -> Self {
        self.login = LoginSwitch::unsupported();
        self
    }

    pub fn reporting(self, warnings: Vec<String>, error: Option<String>) -> Self {
        {
            let mut loaded = self.loaded.borrow_mut();
            loaded.warnings = warnings;
            loaded.error = error;
        }
        self
    }

    pub fn saving_notes(self, notes: Vec<String>) -> Self {
        *self.save_notes.borrow_mut() = notes;
        self
    }

    pub fn failing_save(self, message: &str) -> Self {
        *self.fail_save.borrow_mut() = Some(message.to_string());
        self
    }

    pub fn failing_login(self, message: &str) -> Self {
        *self.fail_login.borrow_mut() = Some(message.to_string());
        self
    }
}

impl Default for Memory {
    fn default() -> Self {
        Memory::new(Settings::default(), Vec::new())
    }
}

impl Store for Memory {
    fn report(&self) -> Loaded {
        self.loaded.borrow().clone()
    }

    fn settings(&self) -> Settings {
        self.loaded.borrow().settings.clone()
    }

    fn save(&self, settings: &Settings) -> Result<Vec<String>, String> {
        if let Some(message) = self.fail_save.borrow().clone() {
            return Err(message);
        }
        self.loaded.borrow_mut().settings = settings.clone();
        Ok(self.save_notes.borrow().clone())
    }

    fn words(&self) -> Vec<String> {
        self.words.borrow().clone()
    }

    fn add_word(&self, word: &str) -> Result<bool, String> {
        let word = word.trim();
        if word.is_empty() {
            return Ok(false);
        }
        let mut words = self.words.borrow_mut();
        if words
            .iter()
            .any(|kept| kept.to_lowercase() == word.to_lowercase())
        {
            return Ok(false);
        }
        words.push(word.to_string());
        words.sort_by_key(|kept| kept.to_lowercase());
        Ok(true)
    }

    fn remove_word(&self, word: &str) -> Result<bool, String> {
        let mut words = self.words.borrow_mut();
        let before = words.len();
        words.retain(|kept| kept.to_lowercase() != word.to_lowercase());
        Ok(words.len() != before)
    }

    fn login_supported(&self) -> bool {
        self.login.get().is_some()
    }

    fn login(&self) -> Result<Login, String> {
        self.login
            .get()
            .ok_or_else(|| "launch at login is unavailable".to_string())
    }

    fn set_login(&self, on: bool) -> Result<(), String> {
        if let Some(message) = self.fail_login.borrow_mut().take() {
            return Err(message);
        }
        self.login.set(Some(Login { on, note: None }));
        Ok(())
    }

    fn folder(&self) -> Option<PathBuf> {
        self.folder.clone()
    }
}
