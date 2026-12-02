use std::cell::RefCell;
use std::path::PathBuf;

use mend_core::settings::{self, Settings};
use mend_core::user_words;

use crate::login_item;

pub trait Store: Send {
    fn settings(&self) -> Settings;
    fn save(&self, settings: &Settings) -> Result<(), String>;
    fn words(&self) -> Vec<String>;
    fn add_word(&self, word: &str) -> Result<bool, String>;
    fn remove_word(&self, word: &str) -> Result<bool, String>;
    fn login_supported(&self) -> bool;
    fn login_enabled(&self) -> Result<bool, String>;
    fn set_login(&self, on: bool) -> Result<(), String>;
    fn folder(&self) -> Option<PathBuf>;
}

pub struct Disk;

impl Store for Disk {
    fn settings(&self) -> Settings {
        settings::default_path()
            .map(|path| settings::load(&path))
            .transpose()
            .ok()
            .flatten()
            .unwrap_or_default()
    }

    fn save(&self, settings: &Settings) -> Result<(), String> {
        let Some(path) = settings::default_path() else {
            return Err("Could not find your settings folder".to_string());
        };
        settings::save(&path, settings).map_err(|error| error.to_string())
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

    fn login_enabled(&self) -> Result<bool, String> {
        login_item::enabled()
    }

    fn set_login(&self, on: bool) -> Result<(), String> {
        login_item::set(on)
    }

    fn folder(&self) -> Option<PathBuf> {
        settings::default_path().and_then(|path| path.parent().map(PathBuf::from))
    }
}

pub struct Memory {
    settings: RefCell<Settings>,
    words: RefCell<Vec<String>>,
    login: RefCell<Option<bool>>,
    folder: Option<PathBuf>,
    fail_save: RefCell<Option<String>>,
    fail_login: RefCell<Option<String>>,
}

impl Memory {
    pub fn new(settings: Settings, words: Vec<String>) -> Self {
        Memory {
            settings: RefCell::new(settings),
            words: RefCell::new(words),
            login: RefCell::new(Some(true)),
            folder: Some(PathBuf::from("/home/user/.config/mend")),
            fail_save: RefCell::new(None),
            fail_login: RefCell::new(None),
        }
    }

    pub fn without_login(mut self) -> Self {
        self.login = RefCell::new(None);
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
    fn settings(&self) -> Settings {
        self.settings.borrow().clone()
    }

    fn save(&self, settings: &Settings) -> Result<(), String> {
        if let Some(message) = self.fail_save.borrow().clone() {
            return Err(message);
        }
        *self.settings.borrow_mut() = settings.clone();
        Ok(())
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
        self.login.borrow().is_some()
    }

    fn login_enabled(&self) -> Result<bool, String> {
        self.login
            .borrow()
            .ok_or_else(|| "launch at login is unavailable".to_string())
    }

    fn set_login(&self, on: bool) -> Result<(), String> {
        if let Some(message) = self.fail_login.borrow_mut().take() {
            return Err(message);
        }
        *self.login.borrow_mut() = Some(on);
        Ok(())
    }

    fn folder(&self) -> Option<PathBuf> {
        self.folder.clone()
    }
}
