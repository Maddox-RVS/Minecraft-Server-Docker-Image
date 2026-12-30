//! Plugins, mods, data packs and resource packs from [Modrinth](https://modrinth.com).

use std::collections::{HashMap, HashSet, VecDeque};
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{LazyLock, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use anyhow::{Context, Result, bail, ensure};
use reqwest::blocking::{Client, RequestBuilder};
use reqwest::{StatusCode, Url};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha1::{Digest, Sha1};

use crate::provisioner::cfgmaker::JarType;
use crate::provisioner::http;
use crate::provisioner::jarinstaller::hex;
use crate::server::pack;

/// The address of the API.
const API: &str = "https://api.modrinth.com/v2";
/// The start of the address of every file.
const FILES: &str = "https://cdn.modrinth.com/";
/// The number of search results to request at once.
const PAGE_SIZE: usize = 20;
/// The number of requests to send at the same time.
const WORKERS: usize = 8;
/// How long an answer is reused. Modrinth allows 300 requests per minute.
const MAX_AGE: Duration = Duration::from_secs(10 * 60);
/// How long a request can take.
const TIMEOUT: Duration = Duration::from_secs(15);
/// How long to wait at most when Modrinth got too many requests, which it counts per
/// minute.
const MAX_WAIT: Duration = Duration::from_secs(65);
/// The maximum number of add-ons to install at once, including the ones they need.
const MAX_INSTALLS: usize = 200;

/// What to look for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Content {
    /// Plugins or mods for this kind of server software.
    Addons(JarType),
    /// Data packs, which work with every kind of server software.
    DataPacks,
    /// Resource packs, which players download from Modrinth.
    ResourcePacks,
}

/// What to look for, and the version it has to work with.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Target {
    /// What to look for.
    pub content: Content,
    /// The Minecraft version.
    pub version: String,
}

impl Target {
    /// Returns the names of the loaders whose add-ons the server can use.
    ///
    /// Paper also loads plugins that are made for Bukkit and Spigot.
    ///
    /// # Errors
    ///
    /// Returns an error for add-ons of [`JarType::Vanilla`], which has none.
    fn loaders(&self) -> Result<&'static [&'static str]> {
        match self.content {
            Content::DataPacks => Ok(&["datapack"]),
            Content::ResourcePacks => Ok(&["minecraft"]),
            Content::Addons(JarType::Vanilla) => bail!("vanilla servers can't use plugins or mods"),
            Content::Addons(JarType::Paper) => Ok(&["paper", "spigot", "bukkit"]),
            Content::Addons(JarType::Fabric) => Ok(&["fabric"]),
        }
    }

    /// Returns the end of the names of usable files.
    fn extension(&self) -> &'static str {
        if matches!(self.content, Content::Addons(_)) { ".jar" } else { ".zip" }
    }
}

impl std::fmt::Display for Target {
    fn fmt(&self, formatter: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self.content {
            Content::Addons(jar_type) => write!(formatter, "{jar_type} {}", self.version),
            Content::DataPacks => write!(formatter, "Minecraft {} as a data pack", self.version),
            Content::ResourcePacks => write!(formatter, "Minecraft {} as a resource pack", self.version),
        }
    }
}

/// A plugin, mod or pack in the search results.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Project {
    /// The identifier.
    pub id: String,
    /// The name that is part of the page's address.
    pub slug: String,
    /// The name.
    pub title: String,
    /// The name of the author.
    pub author: String,
    /// A short description.
    pub description: String,
    /// How often it was downloaded.
    pub downloads: u64,
    /// The version that fits the server.
    pub version: String,
    /// Whether that version is a beta or alpha version.
    pub preview: bool,
    /// The size of the file in bytes.
    pub size: u64,
}

/// A part of the search results.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Page {
    /// The results that fit the server.
    pub projects: Vec<Project>,
    /// Where the next part starts, or `None` if this is the last one.
    pub next: Option<usize>,
}

/// Something that a [`Plan`] installs.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Install {
    /// The identifier of the version.
    pub release: String,
    /// The name of the plugin, mod or data pack.
    pub title: String,
    /// The version.
    pub version: String,
    /// The size of the file in bytes.
    pub size: u64,
    /// The name of the add-on that needs this one, or `None` if it was chosen.
    pub needed_by: Option<String>,
    /// Whether an installed version is replaced.
    pub update: bool,
}

/// What has to be installed for a choice of add-ons.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Plan {
    /// The chosen add-ons and the ones they need.
    pub installs: Vec<Install>,
    /// Problems that the user should know about.
    pub warnings: Vec<String>,
}

/// Where an installed file comes from.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Origin {
    /// The identifier of the project.
    pub project: String,
    /// The newest version, if it is newer than the installed one.
    pub update: Option<String>,
}

/// An installed file, as [`Catalog::plan`] needs it.
pub struct Installed {
    /// The identifier of its project.
    pub project: String,
    /// Whether the server loads it.
    pub enabled: bool,
}

/// A downloaded file.
pub struct Download {
    /// Where the file is.
    pub path: PathBuf,
    /// The identifier of its project.
    pub project: String,
}

/// A resource pack that players can download from Modrinth.
pub struct PackLink {
    /// The name.
    pub title: String,
    /// The address of the file.
    pub url: String,
    /// The SHA-1 checksum of the file.
    pub sha1: String,
    /// The names of the mods or packs that a player needs for it.
    pub needs: Vec<String>,
}

/// Splits the address of a file on Modrinth into the identifier of the project and the file's name.
///
/// Returns `None` for any other address.
pub fn split_link(url: &str) -> Option<(&str, String)> {
    let mut parts = url.strip_prefix(FILES)?.strip_prefix("data/")?.split('/');
    let (project, file) = (parts.next()?, parts.next_back()?);
    let mut bytes = vec![];
    let mut rest = file.as_bytes();
    while let [first, tail @ ..] = rest {
        let code = tail.get(..2).filter(|_| *first == b'%').and_then(|digits| u8::from_str_radix(str::from_utf8(digits).ok()?, 16).ok());
        bytes.push(code.unwrap_or(*first));
        rest = if code.is_some() { &tail[2..] } else { tail };
    }
    Some((project, String::from_utf8_lossy(&bytes).into_owned()))
}

/// A version of a project.
#[derive(Debug, Clone, PartialEq)]
struct Release {
    /// The identifier of the version.
    id: String,
    /// The identifier of the project.
    project: String,
    /// The version in the author's own format.
    number: String,
    /// Whether this is a beta or alpha version.
    preview: bool,
    /// Whether the author says clearly that this version is of use on a server.
    for_servers: bool,
    /// When it was published, in a format that sorts by time.
    published: String,
    /// The name of the file.
    file: String,
    /// The address of the file.
    url: String,
    /// The size of the file in bytes.
    size: u64,
    /// The checksum of the file.
    sha1: String,
    /// The projects or versions it needs.
    needs: Vec<Need>,
    /// The identifiers of the projects it does not work with.
    conflicts: Vec<String>,
}

/// Something that a [`Release`] needs.
#[derive(Debug, Clone, PartialEq)]
enum Need {
    /// Any version of the project with this identifier.
    Project(String),
    /// The project of the version with this identifier.
    Version(String),
}

impl Release {
    /// Reads a version from the API's answer.
    ///
    /// Returns `None` if it does not fit the target or has no usable file. That includes add-ons that
    /// only work in the game and not on a server, and resource packs that are too big for Minecraft.
    fn read(value: &Value, target: &Target) -> Option<Self> {
        let text = |value: &Value| Some(value.as_str()?.to_string());
        let texts = |value: &Value| value.as_array().into_iter().flatten().filter_map(text).collect::<Vec<_>>();
        let environment = value["environment"].as_str().unwrap_or_default();
        let is_resource_pack = target.content == Content::ResourcePacks;
        if !is_resource_pack && matches!(environment, "client_only" | "singleplayer_only") {
            return None;
        }
        let (versions, loaders) = (texts(&value["game_versions"]), texts(&value["loaders"]));
        let usable = target.loaders().unwrap_or_default();
        if !versions.contains(&target.version) || !loaders.iter().any(|loader| usable.contains(&loader.as_str())) {
            return None;
        }
        let usable = |file: &&Value| file["filename"].as_str().is_some_and(|name| is_safe_name(name, target.extension()));
        let files: Vec<&Value> = value["files"].as_array()?.iter().filter(usable).collect();
        let file = files.iter().find(|file| file["primary"] == true).or(files.first())?;
        if is_resource_pack && file["size"].as_u64()? > pack::MAX_SIZE {
            return None;
        }
        let of_kind = |kind: &'static str| {
            value["dependencies"].as_array().into_iter().flatten().filter(move |entry| entry["dependency_type"] == kind)
        };
        let need = |entry: &Value| {
            text(&entry["project_id"]).map(Need::Project).or_else(|| text(&entry["version_id"]).map(Need::Version))
        };
        Some(Self {
            id: text(&value["id"])?,
            project: text(&value["project_id"])?,
            number: text(&value["version_number"])?,
            preview: value["version_type"] != "release",
            for_servers: !matches!(environment, "" | "unknown" | "client_only_server_optional"),
            published: text(&value["date_published"])?,
            file: text(&file["filename"])?,
            url: text(&file["url"]).filter(|url| url.starts_with(FILES))?,
            size: file["size"].as_u64()?,
            sha1: text(&file["hashes"]["sha1"])?,
            needs: of_kind("required").filter_map(need).collect(),
            conflicts: of_kind("incompatible").filter_map(|entry| text(&entry["project_id"])).collect(),
        })
    }
}

/// Returns whether a file name has this extension and can be used as it is.
fn is_safe_name(name: &str, extension: &str) -> bool {
    name.ends_with(extension)
        && name.len() <= 200
        && !name.starts_with('.')
        && !name.chars().any(|character| matches!(character, '/' | '\\') || character.is_control())
}

/// Returns the newest version that fits a server. Beta and alpha versions only count if there is
/// nothing else.
fn best(answer: &Value, target: &Target) -> Option<Release> {
    let releases = answer.as_array()?.iter().filter_map(|value| Release::read(value, target));
    releases.max_by(|a, b| (!a.preview, &a.published).cmp(&(!b.preview, &b.published)))
}

/// Answers of the API that are used again.
#[derive(Default)]
struct Cache {
    /// The best version of each project for a server, or `None` if nothing fits.
    releases: HashMap<(Target, String), (Instant, Option<Release>)>,
    /// The names of projects.
    titles: HashMap<String, String>,
    /// The checksums of files, with the size and modification time they had.
    checksums: HashMap<PathBuf, ((u64, Option<SystemTime>), String)>,
}

/// The connection to Modrinth.
#[derive(Default)]
pub struct Catalog {
    /// What is known already.
    cache: Mutex<Cache>,
}

impl Catalog {
    /// Runs something with the cache.
    fn cached<T>(&self, work: impl FnOnce(&mut Cache) -> T) -> T {
        work(&mut self.cache.lock().unwrap_or_else(PoisonError::into_inner))
    }

    /// Searches for add-ons that have a version for a server.
    ///
    /// Without a `query`, the ones with the most downloads come first. `offset` is where the
    /// results start.
    ///
    /// # Errors
    ///
    /// Returns an error if Modrinth cannot be reached or its answer is not understood.
    pub fn search(&self, target: &Target, query: &str, offset: usize) -> Result<Page> {
        let loaders: Vec<String> = target.loaders()?.iter().map(|loader| format!("categories:{loader}")).collect();
        let facets = json!([loaders, [format!("versions:{}", target.version)]]).to_string();
        let index = if query.is_empty() { "downloads" } else { "relevance" };
        let (offset_text, limit) = (offset.to_string(), PAGE_SIZE.to_string());
        let answer = get("search", &[("query", query), ("facets", &facets), ("index", index), ("offset", &offset_text), ("limit", &limit)])?;
        let hits = answer["hits"].as_array().context("Modrinth sent an unexpected answer")?;
        let ids: Vec<String> = hits.iter().filter_map(|hit| Some(hit["project_id"].as_str()?.to_string())).collect();
        // The search knows the versions and the loaders of a project, but not which of them belong
        // together, so every result is checked
        let releases = self.releases(target, &ids)?;
        let text = |value: &Value| value.as_str().unwrap_or_default().to_string();
        let projects: Vec<Project> = hits
            .iter()
            .filter_map(|hit| {
                let id = text(&hit["project_id"]);
                let release = releases.get(&id)?;
                // The project's own entry can be older than the one of the version
                let on_server = target.content != Content::ResourcePacks;
                if on_server && !release.for_servers && hit["server_side"] == "unsupported" {
                    return None;
                }
                Some(Project {
                    slug: text(&hit["slug"]),
                    title: text(&hit["title"]),
                    author: text(&hit["author"]),
                    description: text(&hit["description"]),
                    downloads: hit["downloads"].as_u64().unwrap_or_default(),
                    version: release.number.clone(),
                    preview: release.preview,
                    size: release.size,
                    id,
                })
            })
            .collect();
        self.cached(|cache| cache.titles.extend(projects.iter().map(|project| (project.id.clone(), project.title.clone()))));
        let end = offset + hits.len();
        let more = !hits.is_empty() && answer["total_hits"].as_u64().is_some_and(|total| end < total as usize);
        Ok(Page { projects, next: more.then_some(end) })
    }

    /// Returns the best version of each project for a server. Projects without one are left out.
    ///
    /// # Errors
    ///
    /// Returns an error if a request fails.
    fn releases(&self, target: &Target, projects: &[String]) -> Result<HashMap<String, Release>> {
        let next = AtomicUsize::new(0);
        let work = || -> Result<Vec<Release>> {
            let mut found = vec![];
            while let Some(project) = projects.get(next.fetch_add(1, Ordering::Relaxed)) {
                found.extend(self.release(target, project)?);
            }
            Ok(found)
        };
        let results: Vec<Result<Vec<Release>>> = thread::scope(|scope| {
            let workers: Vec<_> = (0..WORKERS.min(projects.len())).map(|_| scope.spawn(work)).collect();
            workers.into_iter().map(|worker| worker.join().unwrap_or_else(|_| bail!("a request failed"))).collect()
        });
        let found: Vec<Vec<Release>> = results.into_iter().collect::<Result<_>>()?;
        Ok(found.into_iter().flatten().map(|release| (release.project.clone(), release)).collect())
    }

    /// Returns the best version of a project for a server, or `None` if nothing fits.
    ///
    /// # Errors
    ///
    /// Returns an error if the request fails.
    fn release(&self, target: &Target, project: &str) -> Result<Option<Release>> {
        let key = (target.clone(), project.to_string());
        let known = self.cached(|cache| cache.releases.get(&key).filter(|(at, _)| at.elapsed() < MAX_AGE).cloned());
        if let Some((_, release)) = known {
            return Ok(release);
        }
        let (loaders, versions) = (json!(target.loaders()?).to_string(), json!([target.version]).to_string());
        let query = [("loaders", loaders.as_str()), ("game_versions", &versions), ("include_changelog", "false")];
        let release = best(&get(&format!("project/{project}/version"), &query)?, target);
        self.cached(|cache| {
            cache.releases.retain(|_, (at, _)| at.elapsed() < MAX_AGE);
            cache.releases.insert(key, (Instant::now(), release.clone()));
        });
        Ok(release)
    }

    /// Returns the name of a project.
    ///
    /// # Errors
    ///
    /// Returns an error if the request fails.
    fn title(&self, project: &str) -> Result<String> {
        if let Some(title) = self.cached(|cache| cache.titles.get(project).cloned()) {
            return Ok(title);
        }
        let title = get(&format!("project/{project}"), &[])?["title"].as_str().unwrap_or(project).to_string();
        self.cached(|cache| cache.titles.insert(project.into(), title.clone()));
        Ok(title)
    }

    /// Returns the link to the best version of a resource pack.
    ///
    /// # Errors
    ///
    /// Returns an error if a request fails or nothing fits the target.
    pub fn pack_link(&self, target: &Target, project: &str) -> Result<PackLink> {
        let title = self.title(project)?;
        let release = self.release(target, project)?.with_context(|| format!("there is no {title} for {target}"))?;
        let needs = release.needs.iter().filter_map(|need| match need {
            // It can be gone from Modrinth, which is no reason to refuse the pack
            Need::Project(project) => self.title(project).ok(),
            Need::Version(_) => None,
        });
        Ok(PackLink { needs: needs.collect(), title, url: release.url, sha1: release.sha1 })
    }

    /// Works out what to install for a choice of projects, including everything they need.
    ///
    /// Needed projects that are installed already are left out.
    ///
    /// # Errors
    ///
    /// Returns an error if a request fails or there is too much to install.
    pub fn plan(&self, target: &Target, chosen: &[String], installed: &[Installed]) -> Result<Plan> {
        let mut plan = Plan::default();
        let mut queue: VecDeque<(String, Option<String>)> = chosen.iter().map(|project| (project.clone(), None)).collect();
        let mut seen: HashSet<String> = chosen.iter().cloned().collect();
        let mut conflicts = vec![];
        while let Some((project, needed_by)) = queue.pop_front() {
            let title = self.title(&project)?;
            let Some(release) = self.release(target, &project)? else {
                let nothing = format!("there is no {title} for {target}");
                plan.warnings.push(match needed_by {
                    Some(parent) => format!("{parent} needs {title}, but {nothing}"),
                    None => format!("{title} is left out, because {nothing}"),
                });
                continue;
            };
            for need in &release.needs {
                let needed = match need {
                    Need::Project(project) => project.clone(),
                    Need::Version(version) => {
                        let answer = get(&format!("version/{version}"), &[])?;
                        answer["project_id"].as_str().context("Modrinth sent an unexpected answer")?.to_string()
                    }
                };
                let mut present = installed.iter().filter(|installed| installed.project == needed).peekable();
                if present.peek().is_some() {
                    if !present.any(|installed| installed.enabled) && !seen.contains(&needed) {
                        plan.warnings.push(format!("{title} needs {}, which is disabled", self.title(&needed)?));
                    }
                } else if seen.insert(needed.clone()) {
                    queue.push_back((needed, Some(title.clone())));
                }
            }
            conflicts.extend(release.conflicts.iter().map(|other| (title.clone(), other.clone())));
            plan.installs.push(Install {
                release: release.id,
                title,
                version: release.number,
                size: release.size,
                needed_by,
                update: installed.iter().any(|installed| installed.project == project),
            });
            ensure!(plan.installs.len() <= MAX_INSTALLS, "that's too much to install at once");
        }
        for (title, other) in conflicts {
            if seen.contains(&other) || installed.iter().any(|installed| installed.enabled && installed.project == other) {
                plan.warnings.push(format!("{title} doesn't work together with {}", self.title(&other)?));
            }
        }
        Ok(plan)
    }

    /// Finds out which files come from Modrinth, and whether there are newer versions.
    ///
    /// Only the checksums of the files are sent. Files that Modrinth does not know are left out.
    ///
    /// # Errors
    ///
    /// Returns an error if a request fails.
    pub fn origins(&self, target: &Target, files: &[PathBuf]) -> Result<HashMap<PathBuf, Origin>> {
        let sums: Vec<(&PathBuf, String)> = files.iter().filter_map(|path| Some((path, self.checksum(path).ok()?))).collect();
        if sums.is_empty() {
            return Ok(HashMap::new());
        }
        let hashes: Vec<&String> = sums.iter().map(|(_, sum)| sum).collect();
        let current = post("version_files", &json!({ "hashes": hashes, "algorithm": "sha1" }))?;
        let request = json!({
            "hashes": hashes, "algorithm": "sha1", "loaders": target.loaders()?, "game_versions": [target.version],
        });
        let latest = post("version_files/update", &request)?;
        // The latest version can be a beta version, so the best one is only looked up if they differ
        let project = |sum: &String| current[sum]["project_id"].as_str().map(str::to_string);
        let changed = |sum: &&String| latest[*sum]["id"].is_string() && latest[*sum]["id"] != current[*sum]["id"];
        let outdated: Vec<String> = hashes.iter().copied().filter(changed).filter_map(project).collect();
        let releases = self.releases(target, &outdated)?;
        let origin = |sum: &String| {
            let project = project(sum)?;
            let newer = releases.get(&project).filter(|release| {
                current[sum]["id"] != release.id.as_str() && current[sum]["date_published"].as_str() < Some(&release.published)
            });
            Some(Origin { update: newer.map(|release| release.number.clone()), project })
        };
        Ok(sums.iter().filter_map(|(path, sum)| Some(((*path).clone(), origin(sum)?))).collect())
    }

    /// Returns the SHA-1 checksum of a file, which is only read again after it changed.
    ///
    /// # Errors
    ///
    /// Returns an error if the file cannot be read.
    fn checksum(&self, path: &Path) -> Result<String> {
        let metadata = fs::metadata(path)?;
        let state = (metadata.len(), metadata.modified().ok());
        let known = self.cached(|cache| cache.checksums.get(path).filter(|(seen, _)| *seen == state).cloned());
        if let Some((_, sum)) = known {
            return Ok(sum);
        }
        let mut hasher = Sha1::new();
        copy(&mut File::open(path)?, |bytes| {
            hasher.update(bytes);
            Ok(())
        })?;
        let sum = hex(&hasher.finalize());
        self.cached(|cache| cache.checksums.insert(path.into(), (state, sum.clone())));
        Ok(sum)
    }
}

/// Downloads versions into a folder and checks that they are intact.
///
/// `before` receives the total size before the first download. `progress` receives the number of
/// bytes downloaded and the total, and can return an error to cancel.
///
/// # Errors
///
/// Returns an error if a version is not made for the server, or a file cannot be downloaded or
/// written, or is damaged.
pub fn download(
    target: &Target,
    releases: &[String],
    folder: &Path,
    before: impl FnOnce(u64) -> Result<()>,
    mut progress: impl FnMut(u64, u64) -> Result<()>,
) -> Result<Vec<Download>> {
    ensure!(!releases.is_empty() && releases.len() <= MAX_INSTALLS, "there's nothing to install");
    let answer = get("versions", &[("ids", &json!(releases).to_string())])?;
    let found: Vec<Release> = answer.as_array().into_iter().flatten().filter_map(|value| Release::read(value, target)).collect();
    ensure!(found.len() == releases.len(), "not everything works with the server's version anymore, search again");
    let total = found.iter().map(|release| release.size).sum();
    before(total)?;
    let client = http::download_client()?;
    let mut done = 0;
    let mut downloads = vec![];
    for (index, release) in found.into_iter().enumerate() {
        let error = || format!("could not download {}", release.file);
        // Two projects can use the same file name
        let place = folder.join(index.to_string());
        fs::create_dir_all(&place)?;
        let path = place.join(&release.file);
        let mut response = client.get(&release.url).send().and_then(|reply| reply.error_for_status()).with_context(error)?;
        let (mut file, mut hasher) = (File::create(&path)?, Sha1::new());
        let start = done;
        copy(&mut response, |bytes| {
            done += bytes.len() as u64;
            ensure!(done - start <= release.size, "the file is bigger than it should be");
            hasher.update(bytes);
            file.write_all(bytes)?;
            progress(done, total)
        })
        .with_context(error)?;
        ensure!(hex(&hasher.finalize()) == release.sha1, "the download of {} is damaged, try again", release.file);
        downloads.push(Download { path, project: release.project });
    }
    Ok(downloads)
}

/// Reads everything from `source` in small parts.
///
/// # Errors
///
/// Returns an error if reading fails or `take` returns one.
fn copy(source: &mut impl Read, mut take: impl FnMut(&[u8]) -> Result<()>) -> Result<()> {
    let mut buffer = vec![0; 64 * 1024];
    loop {
        match source.read(&mut buffer)? {
            0 => return Ok(()),
            count => take(&buffer[..count])?,
        }
    }
}

/// Returns the client for the API, which keeps its connections open between requests.
///
/// # Errors
///
/// Returns an error if the client cannot be set up.
fn client() -> Result<Client> {
    static CLIENT: LazyLock<Option<Client>> = LazyLock::new(|| http::client().ok());
    CLIENT.clone().context("could not set up the connection to Modrinth")
}

/// Requests something from the API.
///
/// # Errors
///
/// Returns an error if Modrinth cannot be reached, refuses the request, or does not send JSON.
fn get(path: &str, query: &[(&str, &str)]) -> Result<Value> {
    let url = Url::parse_with_params(&format!("{API}/{path}"), query)?;
    send(client()?.get(url))
}

/// Sends data to the API and returns its answer.
///
/// # Errors
///
/// Returns an error in the same cases as [`get`].
fn post(path: &str, data: &Value) -> Result<Value> {
    send(client()?.post(format!("{API}/{path}")).json(data))
}

/// Sends a request and reads the answer.
///
/// If Modrinth got too many requests, this waits until it accepts more, for up to [`MAX_WAIT`].
///
/// # Errors
///
/// Returns an error in the same cases as [`get`].
fn send(request: RequestBuilder) -> Result<Value> {
    let start = Instant::now();
    loop {
        let attempt = request.try_clone().context("the request can't be repeated")?.timeout(TIMEOUT);
        // The original error holds the whole address, which is of no use to the reader
        let Ok(reply) = attempt.send() else { bail!("Modrinth can't be reached, check the internet connection") };
        if reply.status() == StatusCode::TOO_MANY_REQUESTS {
            let header = reply.headers().get("X-Ratelimit-Reset").and_then(|value| value.to_str().ok()?.parse().ok());
            let wait = Duration::from_secs(header.unwrap_or(5_u64).saturating_add(1));
            ensure!(start.elapsed() + wait <= MAX_WAIT, "Modrinth is getting too many requests, try again in a minute");
            thread::sleep(wait);
            continue;
        }
        ensure!(reply.status().is_success(), "Modrinth can't answer right now ({})", reply.status());
        return reply.json().context("Modrinth sent an unexpected answer");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_are_split() {
        let link = |url| split_link(url).map(|(project, file)| format!("{project} {file}"));
        assert_eq!(link("https://cdn.modrinth.com/data/AB/versions/CD/Low%20Fire+%C2%A78.zip").unwrap(), "AB Low Fire+§8.zip");
        assert_eq!(link("https://cdn.modrinth.com/data/AB/versions/CD/100%.zip").unwrap(), "AB 100%.zip");
        assert_eq!(link("https://example.com/data/AB/versions/CD/a.zip"), None);
    }

    #[test]
    fn resource_packs_only_need_a_fitting_file() {
        let target = Target { content: Content::ResourcePacks, version: "1.21".into() };
        let release = |size: u64| {
            let value = json!({
                "id": "v", "project_id": "p", "version_number": "1", "version_type": "release", "environment": "client_only",
                "date_published": "2026", "game_versions": ["1.21"], "loaders": ["minecraft"], "dependencies": [],
                "files": [{ "filename": "a.zip", "primary": true, "url": format!("{FILES}a.zip"), "size": size, "hashes": { "sha1": "0" } }],
            });
            Release::read(&value, &target)
        };
        assert!(release(5).is_some());
        assert!(release(pack::MAX_SIZE + 1).is_none());
    }

    fn version(id: &str, kind: &str, published: &str, loader: &str) -> Value {
        json!({
            "id": id, "project_id": "p", "version_number": id, "version_type": kind, "date_published": published,
            "game_versions": ["26.4", "26.4.1"], "loaders": [loader], "environment": "server_only",
            "files": [
                { "primary": false, "filename": "x-sources.jar", "url": "https://cdn.modrinth.com/s", "size": 1, "hashes": { "sha1": "00" } },
                { "primary": true, "filename": "x.jar", "url": "https://cdn.modrinth.com/x", "size": 5, "hashes": { "sha1": "aa" } },
            ],
            "dependencies": [
                { "dependency_type": "required", "project_id": "api", "version_id": null },
                { "dependency_type": "required", "project_id": null, "version_id": "v1" },
                { "dependency_type": "optional", "project_id": "extra", "version_id": null },
                { "dependency_type": "incompatible", "project_id": "enemy", "version_id": null },
            ],
        })
    }

    #[test]
    fn picks_the_newest_version_that_fits() {
        let target = |jar_type, version: &str| Target { content: Content::Addons(jar_type), version: version.into() };
        let (paper, fabric) = (target(JarType::Paper, "26.4.1"), target(JarType::Fabric, "26.4.1"));
        let answer = json!([
            version("beta", "beta", "2026-12-03", "paper"),
            version("old", "release", "2026-12-01", "paper"),
            version("new", "release", "2026-12-02", "spigot"),
            version("mod", "alpha", "2026-12-02", "fabric"),
        ]);
        let found = best(&answer, &paper).unwrap();
        assert_eq!((found.id.as_str(), found.file.as_str(), found.size), ("new", "x.jar", 5));
        assert_eq!(found.needs, [Need::Project("api".into()), Need::Version("v1".into())]);
        assert_eq!(found.conflicts, ["enemy"]);
        assert!(best(&answer, &fabric).unwrap().preview);
        assert_eq!(best(&answer, &target(JarType::Paper, "1.21")), None);
        assert_eq!(best(&answer, &target(JarType::Vanilla, "26.4.1")), None);

        // A version for several loaders has a file for each
        let mut mixed = version("pack", "release", "2026-12-02", "datapack");
        mixed["files"][0]["filename"] = "x.zip".into();
        let packs = Target { content: Content::DataPacks, version: "26.4.1".into() };
        assert_eq!(best(&json!([mixed]), &packs).unwrap().file, "x.zip");
        assert_eq!(best(&answer, &packs), None);
    }

    #[test]
    fn unusable_versions_are_left_out() {
        let good = version("a", "release", "2026", "paper");
        let target = Target { content: Content::Addons(JarType::Paper), version: "26.4.1".into() };
        assert!(Release::read(&good, &target).unwrap().for_servers);
        // Libraries of this kind are also needed on servers
        let mut library = good.clone();
        library["environment"] = "client_only_server_optional".into();
        assert!(!Release::read(&library, &target).unwrap().for_servers);
        for (path, value) in [
            ("/environment", "client_only"),
            ("/environment", "singleplayer_only"),
            ("/files/1/url", "https://example.com/x.jar"),
        ] {
            let mut bad = good.clone();
            *bad.pointer_mut(path).unwrap() = value.into();
            assert_eq!(Release::read(&bad, &target), None, "{path} {value}");
        }
        assert!(is_safe_name("a [1.2] b.jar", ".jar"));
        for name in ["../x.jar", ".x.jar", "a\\x.jar", "a\nx.jar", "x.zip"] {
            assert!(!is_safe_name(name, ".jar"), "{name}");
        }
    }
}
