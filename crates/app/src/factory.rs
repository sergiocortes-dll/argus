use std::path::PathBuf;
use std::time::{Duration, Instant};

use pipelines::Status;

use crate::form::Form;
use crate::layout::Area;
use crate::pages::{self, Card, Detail, Loaded, Page, Source};
use crate::panel::Pick;
use crate::{App, AppEvent};

const REFRESH: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Screen {
    Home,
    Work,
    Pipelines,
    Agents,
    Docs,
    Doc(PathBuf),
    Route(String),
    File(String, String),
    Task(String),
    Run(String),
    Form,
    Terminal,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Hit {
    Show(Screen),
    Do(crate::shortcuts::Action),
    Pick(Pick),
    Tab(String),
    Open(String),
    NewWork(Option<String>, Option<String>),
    NewTask,
    AddPipeline,
    Find,
    Field(usize),
    Choice(usize, String),
    Submit,
    Discard(String),
    Cancel,
}

pub(crate) struct Spot {
    pub visible: Area,
    pub bounds: Area,
    pub hit: Hit,
}

pub(crate) struct Factory {
    pub screen: Screen,
    pub sidebar: bool,
    pub cards: Vec<Card>,
    pub ready: bool,
    pub page: Option<Page>,
    pub tab: String,
    pub scroll: f32,
    pub overflow: f32,
    pub header: f32,
    pub focus: Option<(usize, Hit)>,
    pub reveal: bool,
    pub spots: Vec<Spot>,
    pub notice: Option<String>,
    pub form: Option<Form>,
    pub back: Screen,
    loading: bool,
    due: Instant,
}

impl Default for Factory {
    fn default() -> Self {
        Self {
            screen: Screen::Terminal,
            sidebar: true,
            cards: Vec::new(),
            ready: false,
            page: None,
            tab: String::new(),
            scroll: 0.0,
            overflow: 0.0,
            header: 0.0,
            focus: None,
            reveal: false,
            spots: Vec::new(),
            notice: None,
            form: None,
            back: Screen::Home,
            loading: false,
            due: Instant::now(),
        }
    }
}

impl Factory {
    pub(crate) fn detail(&self) -> Option<&Detail> {
        match &self.page {
            Some(Page::Run(detail)) => Some(detail),
            _ => None,
        }
    }

    pub(crate) fn forget_team(&mut self) {
        self.cards.clear();
        self.ready = false;
        self.page = None;
        self.form = None;
        if !matches!(self.screen, Screen::Terminal) {
            self.screen = Screen::Home;
        }
    }

    fn accept(&mut self, page: Page) {
        if let Page::Run(detail) = &page {
            let moved = self
                .detail()
                .is_none_or(|old| old.first_tab != detail.first_tab);
            if moved || !detail.tabs.iter().any(|tab| tab.name == self.tab) {
                self.tab.clone_from(&detail.first_tab);
                self.scroll = 0.0;
            }
            if detail.card.status != Status::Waiting {
                self.form = None;
            }
        }
        self.page = Some(page);
    }
}

impl App {
    pub(crate) fn on_page(&self) -> bool {
        self.factory.screen != Screen::Terminal
    }

    pub(crate) fn show_screen(&mut self, screen: Screen) {
        let factory = &mut self.factory;
        if factory.screen != screen {
            factory.scroll = 0.0;
            factory.focus = None;
            factory.notice = None;
            factory.page = None;
            factory.tab.clear();
            if screen != Screen::Form {
                factory.form = None;
            }
        }
        factory.screen = screen;
        self.refresh_factory();
        self.pacer.mark_dirty();
        self.update_title();
    }

    pub(crate) fn refresh_factory(&mut self) {
        self.factory.due = Instant::now();
    }

    fn source(&self) -> Option<Source> {
        let team = self.teams.as_ref()?.active.as_ref()?;
        Some(Source {
            root: team.root.clone(),
            team: team.name.clone(),
            home: self.team_env.as_ref()?.home.clone(),
            agent: self.settings.agent.clone(),
        })
    }

    // Loads in the background while a page is visible and returns when to look again.
    pub(crate) fn factory_tick(&mut self, now: Instant) -> Option<Instant> {
        if !self.on_page() || self.factory.loading {
            return None;
        }
        if now < self.factory.due {
            return Some(self.factory.due);
        }
        self.factory.due = now + REFRESH;
        let minimized = self.window.as_ref().and_then(|w| w.is_minimized());
        if minimized == Some(true) {
            return Some(self.factory.due);
        }
        let Some(source) = self.source() else {
            if !self.factory.ready {
                self.factory.ready = true;
                self.pacer.mark_dirty();
            }
            return Some(self.factory.due);
        };
        let screen = self.factory.screen.clone();
        let known = self
            .factory
            .detail()
            .map(|detail| (detail.card.clone(), detail.history));
        let proxy = self.proxy.clone();
        let spawned = std::thread::Builder::new()
            .name("argus-factory".into())
            .spawn(move || {
                let loaded = pages::load(&source, screen, known);
                let _ = proxy.send_event(AppEvent::Factory(source.team, Box::new(loaded)));
            });
        match spawned {
            Ok(_) => self.factory.loading = true,
            Err(error) => self.factory.notice = Some(format!("cannot read the team: {error}")),
        }
        None
    }

    pub(crate) fn factory_loaded(&mut self, team: &teams_domain::TeamName, loaded: Loaded) {
        self.factory.loading = false;
        let active = self.teams.as_ref().and_then(|t| t.active.as_ref());
        if active.is_none_or(|active| &active.name != team) {
            return self.refresh_factory();
        }
        let factory = &mut self.factory;
        let mut changed = !factory.ready || factory.cards != loaded.cards;
        factory.ready = true;
        factory.cards = loaded.cards;
        if factory.screen != loaded.screen {
            factory.due = Instant::now();
        } else {
            match loaded.page {
                Some(Ok(page)) if factory.page.as_ref() != Some(&page) => {
                    factory.accept(page);
                    changed = true;
                }
                Some(Err(error)) if factory.notice.as_ref() != Some(&error) => {
                    factory.notice = Some(error);
                    changed = true;
                }
                _ => {}
            }
        }
        if changed {
            self.pacer.mark_dirty();
        }
    }
}
