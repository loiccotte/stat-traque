//! Fiches matchup des OTP : import (F36) et format ouvert, partageable (F38).
//!
//! Les one-tricks tiennent souvent un tableau (Google Sheet) avec, pour chaque
//! adversaire : la difficulté, les runes, les sorts, l'objet de départ et des
//! conseils de lane. Ce module :
//!  1. lit ce tableau exporté en CSV (fichier, ou lien Google Sheet téléchargé
//!     UNE fois à l'import), en devinant les colonnes d'après leurs titres, ou avec
//!     des colonnes choisies à la main (`adversaire=A conseils=F+G`) ;
//!  2. le range dans NOTRE format, ouvert et lisible (un TSV commenté), dans
//!     `%APPDATA%\stat-traque\matchups\<Champion>__<auteur>-<empreinte>.tsv`. Ce fichier se
//!     partage tel quel entre amis et se ré-importe sans rien perdre ;
//!  3. retrouve la fiche d'un matchup (`conseils_pour`) en lisant EN FLUX les
//!     seuls fichiers du champion joué : rien n'est gardé en RAM entre deux appels.
//!
//! Règles (docs/FEATURES.md, section 4) : les fiches sont importées par
//! l'utilisateur lui-même, l'auteur est OBLIGATOIRE et toujours affiché, et l'app
//! n'embarque aucune fiche (il faut l'accord de l'auteur pour en distribuer une).
//!
//! Coût : 0 requête Riot. Aucune dépendance ajoutée (petit lecteur CSV maison).
//! L'import est une commande ponctuelle ; la lecture d'une fiche coûte quelques Ko
//! de lecture disque et quelques centaines d'octets de RAM le temps de l'affichage.
//!
//! Format ouvert (version 1), un fichier par champion joué et par auteur :
//! ```text
//! #stat-traque matchups 1
//! #champion → Zed
//! #auteur → Zedking
//! #source → https://docs.google.com/spreadsheets/d/...
//! adversaire → difficulte → runes → sorts → depart → conseils
//! Ahri → 7/10 → Électrocution → Embrasement → Lame de Doran → Esquive le charme\npuis...
//! ```
//! (` → ` = une tabulation)
//! - `champion` et `adversaire` sont les identifiants Data Dragon (« MonkeyKing »
//!   pour Wukong) : ils ne changent ni avec la langue ni avec le patch ;
//! - les autres colonnes gardent le texte de l'auteur, tel quel ;
//! - dans une case : `\n` = retour à la ligne, `\t` = tabulation, `\\` = barre `\`.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};

use crate::ddragon::DonneesJeu;

/// Première ligne de notre format : sert à le reconnaître à l'import.
const ENTETE_FORMAT: &str = "#stat-traque matchups 1";
/// Un export CSV de fiche fait quelques dizaines de Ko : au-delà, c'est une erreur
/// (mauvais lien, page HTML...). Borne la RAM de l'import.
const TAILLE_MAX: u64 = 2 * 1024 * 1024;
/// Le titre des colonnes est cherché dans les premières lignes seulement
/// (les tableaux ont souvent un titre ou une légende au-dessus).
const LIGNES_TITRE_MAX: usize = 15;

// ---------- Les données d'une fiche ----------

/// Les colonnes que l'on sait lire, dans l'ordre du format ouvert.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Champ {
    Adversaire,
    Difficulte,
    Runes,
    Sorts,
    Depart,
    Conseils,
}

impl Champ {
    const TOUS: [Champ; 6] =
        [Champ::Adversaire, Champ::Difficulte, Champ::Runes, Champ::Sorts, Champ::Depart, Champ::Conseils];

    /// Nom de la colonne dans notre format (et dans `champ=COLONNE` à l'import).
    fn nom(self) -> &'static str {
        match self {
            Champ::Adversaire => "adversaire",
            Champ::Difficulte => "difficulte",
            Champ::Runes => "runes",
            Champ::Sorts => "sorts",
            Champ::Depart => "depart",
            Champ::Conseils => "conseils",
        }
    }

    fn depuis_nom(nom: &str) -> Option<Champ> {
        let n = normaliser(nom);
        Champ::TOUS.into_iter().find(|c| c.nom() == n)
    }

    /// Titres de colonne reconnus automatiquement (déjà normalisés : minuscules,
    /// sans accent ni espace). Français et anglais, les deux langues des fiches OTP.
    fn synonymes(self) -> &'static [&'static str] {
        match self {
            Champ::Adversaire => &[
                "adversaire", "adv", "matchup", "matchups", "vs", "contre", "ennemi", "enemy",
                "opponent", "champion", "champ", "champions", "championennemi", "enemychampion",
                "championadverse",
            ],
            Champ::Difficulte => &["difficulte", "diff", "difficulty", "danger", "rating"],
            Champ::Runes => &["runes", "rune", "keystone", "page", "pagederunes"],
            Champ::Sorts => &["sorts", "sort", "spells", "summoners", "summonerspells", "sums", "invocateur"],
            Champ::Depart => &[
                "depart", "objetdedepart", "objetdepart", "itemdedepart", "start", "starting",
                "startingitem", "startingitems", "starter", "firstitem",
            ],
            Champ::Conseils => &[
                "conseils", "conseil", "tips", "tip", "notes", "howtoplay", "commentjouer",
                "gameplan", "plan", "astuces", "astuce", "explication", "explications", "details",
                "early", "earlygame", "midgame", "lategame", "laning", "phasedelane",
            ],
        }
    }

    /// Ce titre de colonne (normalisé) désigne-t-il ce champ ?
    /// - adversaire : titre EXACT seulement (« Matchup difficulty » n'est pas la
    ///   colonne des adversaires, c'est celle de la difficulté) ;
    /// - les autres : égalité, ou titre qui CONTIENT un synonyme d'au moins 4 lettres
    ///   (« Objet de départ (Faille) », « Matchup tips »).
    fn reconnait(self, titre: &str) -> bool {
        if titre.is_empty() {
            return false;
        }
        if self == Champ::Adversaire {
            return self.synonymes().contains(&titre);
        }
        self.synonymes().iter().any(|s| titre == *s || (s.len() >= 4 && titre.contains(s)))
    }
}

/// Difficulté d'un matchup, déduite du texte de l'auteur (qui reste affiché tel quel).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Difficulte {
    Facile,
    Moyenne,
    Difficile,
    Extreme,
    /// Case vide ou texte qu'on ne sait pas lire.
    Inconnue,
}

impl Difficulte {
    /// « 7/10 », « 3 », « Hard », « Très difficile », « Free win »...
    /// Les nombres sans « /N » sont lus sur 5 s'ils valent au plus 5, sur 10 sinon
    /// (à l'import, `echelle_difficulte` ajoute le « /N » de toute la colonne :
    /// un 5 d'une fiche notée sur 10 reste « moyen »).
    pub fn depuis_texte(texte: &str) -> Difficulte {
        let t = normaliser_espaces(texte);
        if t.is_empty() {
            return Difficulte::Inconnue;
        }
        // 1. Un nombre (éventuellement « x/N », virgule française acceptée).
        let chiffres = t.replace(',', ".");
        let (haut, bas) = match chiffres.split_once('/') {
            Some((a, b)) => (a.trim().parse::<f32>().ok(), b.trim().parse::<f32>().ok()),
            None => (chiffres.trim().parse::<f32>().ok(), None),
        };
        if let Some(x) = haut {
            let echelle = bas.unwrap_or(if x <= 5.0 { 5.0 } else { 10.0 });
            if echelle > 0.0 && (0.0..=echelle).contains(&x) {
                let r = x / echelle;
                return if r <= 0.4 {
                    Difficulte::Facile
                } else if r <= 0.7 {
                    Difficulte::Moyenne
                } else if r < 1.0 {
                    Difficulte::Difficile
                } else {
                    Difficulte::Extreme
                };
            }
        }
        // 2. Des mots ENTIERS (« Évitez » ne contient pas le mot « ez », « Close » pas
        // le mot « lose »). On compare aussi chaque paire de mots voisins collés, pour
        // « très difficile » -> « tresdifficile ». L'ordre compte : extrême d'abord.
        let mots: Vec<String> =
            texte.split(|c: char| !c.is_alphanumeric()).map(normaliser).filter(|m| !m.is_empty()).collect();
        let mut jetons = mots.clone();
        jetons.extend(mots.windows(2).map(|p| format!("{}{}", p[0], p[1])));
        let contient = |liste: &[&str]| jetons.iter().any(|j| liste.contains(&j.as_str()));
        if contient(&["extreme", "tresdifficile", "tresdur", "veryhard", "impossible", "nightmare", "cauchemar", "ban"]) {
            Difficulte::Extreme
        } else if contient(&["difficile", "dur", "hard", "counter", "tough", "defavorable", "desavantage", "losing", "lose", "hardcounter"]) {
            Difficulte::Difficile
        } else if contient(&["moyen", "medium", "skill", "even", "equilibre", "normal", "neutre"]) {
            Difficulte::Moyenne
        } else if contient(&["facile", "easy", "free", "freewin", "gratuit", "ez", "favorable", "avantage", "win"]) {
            Difficulte::Facile
        } else {
            Difficulte::Inconnue
        }
    }

    pub fn texte(self) -> &'static str {
        match self {
            Difficulte::Facile => "facile",
            Difficulte::Moyenne => "moyen",
            Difficulte::Difficile => "difficile",
            Difficulte::Extreme => "extrême",
            Difficulte::Inconnue => "?",
        }
    }
}

/// Une ligne de fiche : ce que l'auteur dit d'UN adversaire.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Conseil {
    /// Identifiant Data Dragon de l'adversaire (« Ahri », « MonkeyKing »).
    pub adversaire: String,
    /// Texte de l'auteur (« 7/10 », « Hard ») ; voir `Difficulte::depuis_texte`.
    pub difficulte: String,
    pub runes: String,
    pub sorts: String,
    pub depart: String,
    pub conseils: String,
}

/// Une fiche complète : un champion joué, un auteur, ses lignes.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Fiche {
    /// Identifiant Data Dragon du champion joué.
    pub champion: String,
    /// Auteur de la fiche : obligatoire, toujours affiché.
    pub auteur: String,
    /// D'où vient la fiche (lien du tableau, nom du fichier) ; peut être vide.
    pub source: String,
    pub lignes: Vec<Conseil>,
}

/// Conseil retrouvé pour un matchup, avec son auteur (crédité à l'affichage).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConseilCredite {
    pub auteur: String,
    pub source: String,
    pub conseil: Conseil,
}

// ---------- Noms de champions ----------

/// Retrouve l'identifiant Data Dragon d'un champion à partir de ce qu'un humain
/// écrit dans un tableau : « Wukong », « wukong », « MonkeyKing », « Kai'Sa »,
/// « Nunu & Willump », « Maître Yi », « Master Yi », et quelques surnoms (« MF », « TF »).
pub struct Noms {
    /// Nom normalisé -> identifiant Data Dragon.
    index: HashMap<String, Box<str>>,
    /// Identifiant Data Dragon -> nom affiché (français).
    affichage: HashMap<Box<str>, Box<str>>,
}

/// Surnoms courants dans les fiches (normalisés) -> identifiant Data Dragon.
/// Seuls ceux dont l'identifiant existe dans le patch sont gardés.
const SURNOMS: &[(&str, &str)] = &[
    ("mf", "MissFortune"),
    ("tf", "TwistedFate"),
    ("j4", "JarvanIV"),
    ("jarvan", "JarvanIV"),
    ("asol", "AurelionSol"),
    ("lb", "Leblanc"),
    ("yi", "MasterYi"),
    ("mundo", "DrMundo"),
    ("nunuwillump", "Nunu"),
    ("nunuetwillump", "Nunu"),
    ("gp", "Gangplank"),
    ("tk", "TahmKench"),
    ("tahm", "TahmKench"),
    ("kha", "Khazix"),
    ("vlad", "Vladimir"),
    ("heimer", "Heimerdinger"),
    ("morde", "Mordekaiser"),
    ("naut", "Nautilus"),
    ("voli", "Volibear"),
    ("ww", "Warwick"),
    ("xin", "XinZhao"),
    ("kass", "Kassadin"),
    ("cass", "Cassiopeia"),
    ("kat", "Katarina"),
    ("trist", "Tristana"),
    ("fiddle", "Fiddlesticks"),
    ("cait", "Caitlyn"),
    ("ez", "Ezreal"),
    ("blitz", "Blitzcrank"),
    ("malph", "Malphite"),
    ("ksante", "KSante"),
    ("renata", "Renata"),
    ("wu", "MonkeyKing"),
];

impl Noms {
    /// À partir de couples (identifiant Data Dragon, nom affiché).
    pub fn depuis_liste<'a>(champions: impl IntoIterator<Item = (&'a str, &'a str)>) -> Noms {
        let mut index = HashMap::new();
        let mut affichage = HashMap::new();
        for (id, nom) in champions {
            let id_box: Box<str> = id.into();
            index.insert(normaliser(id), id_box.clone());
            index.insert(normaliser(nom), id_box.clone());
            affichage.insert(id_box, nom.into());
        }
        for (surnom, id) in SURNOMS {
            if let Some((cle, _)) = affichage.get_key_value(*id) {
                // `entry().or_insert` : un vrai nom de champion reste prioritaire sur un surnom.
                index.entry((*surnom).to_string()).or_insert_with(|| cle.clone());
            }
        }
        Noms { index, affichage }
    }

    pub fn depuis_donnees(d: &DonneesJeu) -> Noms {
        Noms::depuis_liste(d.champions.values().map(|c| (&*c.id, &*c.nom)))
    }

    /// Identifiant Data Dragon d'un nom tapé à la main, s'il est reconnu.
    pub fn resoudre(&self, texte: &str) -> Option<&str> {
        let n = normaliser(texte);
        if n.is_empty() {
            return None;
        }
        self.index.get(&n).map(|id| &**id)
    }

    /// Nom affiché d'un identifiant Data Dragon (l'identifiant lui-même s'il est inconnu).
    pub fn nom<'a>(&'a self, id: &'a str) -> &'a str {
        self.affichage.get(id).map_or(id, |n| &**n)
    }

    /// Une case « adversaire » peut en citer plusieurs : « Ahri / Syndra », « Zed, Talon ».
    /// Renvoie tous les identifiants, ou rien si un seul morceau est inconnu
    /// (on préfère ignorer la ligne qu'inventer un matchup).
    fn resoudre_case(&self, case: &str) -> Vec<String> {
        if let Some(id) = self.resoudre(case) {
            return vec![id.to_string()];
        }
        let morceaux: Vec<&str> =
            case.split(['/', ',', '&', '+', '|', ';']).map(str::trim).filter(|m| !m.is_empty()).collect();
        if morceaux.len() < 2 {
            return Vec::new();
        }
        let ids: Option<Vec<String>> = morceaux.iter().map(|m| self.resoudre(m).map(str::to_string)).collect();
        ids.unwrap_or_default()
    }
}

/// Minuscules, sans accents, seulement lettres et chiffres :
/// « Kai'Sa » -> « kaisa », « Objet de départ » -> « objetdedepart ».
pub fn normaliser(texte: &str) -> String {
    texte.chars().map(sans_accent).filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect()
}

/// Minuscules, espaces simples (pour lire les nombres « 7 / 10 »).
fn normaliser_espaces(texte: &str) -> String {
    texte.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase()
}

/// Les accents du français (et quelques autres) ramenés à leur lettre de base.
fn sans_accent(c: char) -> char {
    match c {
        'à' | 'â' | 'ä' | 'á' | 'ã' | 'å' => 'a',
        'À' | 'Â' | 'Ä' | 'Á' | 'Ã' | 'Å' => 'A',
        'é' | 'è' | 'ê' | 'ë' => 'e',
        'É' | 'È' | 'Ê' | 'Ë' => 'E',
        'î' | 'ï' | 'í' | 'ì' => 'i',
        'Î' | 'Ï' | 'Í' | 'Ì' => 'I',
        'ô' | 'ö' | 'ó' | 'ò' | 'õ' => 'o',
        'Ô' | 'Ö' | 'Ó' | 'Ò' | 'Õ' => 'O',
        'û' | 'ü' | 'ú' | 'ù' => 'u',
        'Û' | 'Ü' | 'Ú' | 'Ù' => 'U',
        'ç' => 'c',
        'Ç' => 'C',
        'ñ' => 'n',
        'Ñ' => 'N',
        'ÿ' => 'y',
        autre => autre,
    }
}

// ---------- Lecture du CSV ----------

/// Lit un texte CSV (norme RFC 4180) en lignes de cases.
/// - séparateur deviné : `,` (Google Sheets), `;` (Excel en français) ou tabulation ;
/// - cases entre guillemets : peuvent contenir le séparateur et des retours à la
///   ligne ; `""` = un guillemet ;
/// - fins de ligne Windows (`\r\n`) ou Unix (`\n`) ; marque BOM du début ignorée.
pub fn lire_csv(texte: &str) -> Vec<Vec<String>> {
    let texte = texte.strip_prefix('\u{feff}').unwrap_or(texte);
    let sep = deviner_separateur(texte);
    let mut lignes = Vec::new();
    let mut ligne = Vec::new();
    let mut case = String::new();
    let mut entre_guillemets = false;
    let mut chars = texte.chars().peekable();
    while let Some(c) = chars.next() {
        if entre_guillemets {
            if c == '"' {
                if chars.peek() == Some(&'"') {
                    chars.next(); // `""` = un guillemet dans la case
                    case.push('"');
                } else {
                    entre_guillemets = false;
                }
            } else {
                case.push(c);
            }
            continue;
        }
        match c {
            '"' if case.is_empty() => entre_guillemets = true,
            '\r' => {} // le `\n` qui suit termine la ligne
            '\n' => {
                ligne.push(std::mem::take(&mut case));
                lignes.push(std::mem::take(&mut ligne));
            }
            c if c == sep => ligne.push(std::mem::take(&mut case)),
            c => case.push(c),
        }
    }
    // Dernière ligne sans retour à la ligne final.
    if !case.is_empty() || !ligne.is_empty() {
        ligne.push(case);
        lignes.push(ligne);
    }
    // Les retours à la ligne Windows DANS une case deviennent de simples `\n`.
    for l in &mut lignes {
        for c in l.iter_mut() {
            if c.contains('\r') {
                *c = c.replace('\r', "");
            }
        }
    }
    lignes
}

/// Le séparateur le plus RÉGULIER (hors guillemets) sur les premières lignes : un
/// vrai séparateur revient le même nombre de fois sur chaque ligne, alors qu'une
/// virgule dans un conseil d'un CSV Excel français (`;`, cases sans guillemets) non.
/// Score d'un candidat = nombre de lignes où il apparaît exactement autant de fois
/// que sur la plupart des lignes (son « mode », > 0). Égalité : `,` puis `;` puis tab.
fn deviner_separateur(texte: &str) -> char {
    const CANDIDATS: [char; 3] = [',', ';', '\t'];
    // Comptes par ligne : comptes[ligne][candidat].
    let mut comptes: Vec<[usize; 3]> = vec![[0; 3]];
    let mut entre_guillemets = false;
    for c in texte.chars() {
        if c == '"' {
            entre_guillemets = !entre_guillemets;
        } else if entre_guillemets {
            continue;
        } else if c == '\n' {
            if comptes.len() >= 20 {
                break;
            }
            comptes.push([0; 3]);
        } else if let Some(k) = CANDIDATS.iter().position(|&x| x == c) {
            if let Some(derniere) = comptes.last_mut() {
                derniere[k] += 1;
            }
        }
    }
    let mut meilleur = (',', 0usize);
    for (k, &sep) in CANDIDATS.iter().enumerate() {
        // Mode des comptes non nuls : la valeur la plus fréquente.
        let mut frequences: HashMap<usize, usize> = HashMap::new();
        for l in comptes.iter().filter(|l| l[k] > 0) {
            *frequences.entry(l[k]).or_default() += 1;
        }
        let score = frequences.values().copied().max().unwrap_or(0);
        if score > meilleur.1 {
            meilleur = (sep, score);
        }
    }
    meilleur.0
}

// ---------- Choix des colonnes ----------

/// Où lire chaque champ dans le tableau (numéros de colonne à partir de 0).
/// `conseils` peut réunir plusieurs colonnes (« Early », « Mid game », « Tips »).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Colonnes {
    pub adversaire: Option<usize>,
    pub difficulte: Option<usize>,
    pub runes: Option<usize>,
    pub sorts: Option<usize>,
    pub depart: Option<usize>,
    pub conseils: Vec<usize>,
}

impl Colonnes {
    fn poser(&mut self, champ: Champ, colonnes: Vec<usize>) {
        let premiere = colonnes.first().copied();
        match champ {
            Champ::Adversaire => self.adversaire = premiere,
            Champ::Difficulte => self.difficulte = premiere,
            Champ::Runes => self.runes = premiere,
            Champ::Sorts => self.sorts = premiere,
            Champ::Depart => self.depart = premiere,
            Champ::Conseils => self.conseils = colonnes,
        }
    }

    /// Nombre de champs trouvés (pour choisir la meilleure ligne de titres).
    fn nombre(&self) -> usize {
        [self.adversaire, self.difficulte, self.runes, self.sorts, self.depart].iter().flatten().count()
            + usize::from(!self.conseils.is_empty())
    }
}

/// Devine les colonnes d'après une ligne de titres.
/// Chaque colonne sert à un seul champ (le premier qui la reconnaît), chaque champ
/// prend la première colonne qui lui correspond, sauf `conseils` qui les prend toutes.
fn colonnes_depuis_titres(titres: &[String]) -> Colonnes {
    let mut c = Colonnes::default();
    let mut prise = vec![false; titres.len()];
    for champ in Champ::TOUS {
        let trouvees: Vec<usize> = titres
            .iter()
            .enumerate()
            .filter(|(i, t)| !prise[*i] && champ.reconnait(&normaliser(t)))
            .map(|(i, _)| i)
            .collect();
        let gardees = if champ == Champ::Conseils { trouvees } else { trouvees.into_iter().take(1).collect() };
        for &i in &gardees {
            prise[i] = true;
        }
        c.poser(champ, gardees);
    }
    c
}

/// Cherche la ligne de titres dans les premières lignes : celle qui a la colonne
/// adversaire et le plus de champs reconnus (au moins 2). Renvoie (numéro, colonnes).
fn trouver_titres(lignes: &[Vec<String>]) -> Option<(usize, Colonnes)> {
    let mut meilleure: Option<(usize, Colonnes)> = None;
    for (i, l) in lignes.iter().enumerate().take(LIGNES_TITRE_MAX) {
        let c = colonnes_depuis_titres(l);
        if c.adversaire.is_some()
            && c.nombre() >= 2
            && meilleure.as_ref().is_none_or(|(_, m)| c.nombre() > m.nombre())
        {
            meilleure = Some((i, c));
        }
    }
    meilleure
}

/// Une référence de colonne tapée par l'utilisateur : lettre(s) comme dans le
/// tableur (`A`, `F`, `AB`), numéro à partir de 1 (`6`), ou titre exact (`Tips`).
fn lire_reference(reference: &str, titres: Option<&[String]>) -> Result<usize, String> {
    let r = reference.trim();
    if let Ok(n) = r.parse::<usize>() {
        return n.checked_sub(1).ok_or_else(|| "les numéros de colonne commencent à 1".to_string());
    }
    // Un titre exact passe AVANT les lettres : `adversaire=vs` = la colonne « VS ».
    let cible = normaliser(r);
    if let Some(i) = titres.and_then(|t| t.iter().position(|t| !cible.is_empty() && normaliser(t) == cible)) {
        return Ok(i);
    }
    if !r.is_empty() && r.len() <= 2 && r.chars().all(|c| c.is_ascii_alphabetic()) {
        // A = 0, Z = 25, AA = 26... comme dans un tableur.
        let n = r.to_ascii_uppercase().bytes().fold(0usize, |acc, b| acc * 26 + usize::from(b - b'A' + 1));
        return Ok(n - 1);
    }
    Err(format!("colonne « {r} » introuvable (lettre, numéro ou titre exact attendu)"))
}

/// Applique les choix `champ=COLONNE` (ex. `conseils=F+G`) par-dessus les colonnes devinées.
pub fn appliquer_choix(base: &mut Colonnes, choix: &[&str], titres: Option<&[String]>) -> Result<(), String> {
    for c in choix {
        let (champ, refs) = c.split_once('=').ok_or_else(|| format!("« {c} » : forme attendue champ=COLONNE"))?;
        let champ = Champ::depuis_nom(champ).ok_or_else(|| {
            format!("champ « {champ} » inconnu (adversaire, difficulte, runes, sorts, depart, conseils)")
        })?;
        let colonnes = refs.split('+').map(|r| lire_reference(r, titres)).collect::<Result<Vec<_>, _>>()?;
        base.poser(champ, colonnes);
    }
    Ok(())
}

// ---------- Import ----------

/// Résultat d'un import : la fiche et ce qui a été écarté (pour prévenir l'utilisateur).
#[derive(Debug, Default)]
pub struct Import {
    pub fiche: Fiche,
    /// Cases « adversaire » non vides qu'on n'a pas su lire (fautes de frappe,
    /// lignes de titre de section...) : au plus 10 exemples gardés.
    pub ignorees: Vec<String>,
    pub nb_ignorees: usize,
}

/// Construit une fiche depuis un CSV déjà lu.
/// `choix` : colonnes forcées (`adversaire=A`...), appliquées après la détection.
pub fn importer_csv(
    texte: &str,
    champion: &str,
    auteur: &str,
    source: &str,
    choix: &[&str],
    noms: &Noms,
) -> Result<Import, String> {
    let auteur = auteur.trim();
    if auteur.is_empty() {
        return Err("l'auteur de la fiche est obligatoire (il est toujours affiché)".into());
    }
    let champion = noms.resoudre(champion).ok_or_else(|| format!("champion « {champion} » inconnu"))?;
    let lignes = lire_csv(texte);
    let titres = trouver_titres(&lignes);
    let (debut, mut colonnes) = match &titres {
        Some((i, c)) => (i + 1, c.clone()),
        None => (0, Colonnes::default()),
    };
    // Titres pour les colonnes forcées par leur nom : la ligne détectée, sinon la 1re.
    let ligne_titres = titres.as_ref().map(|(i, _)| lignes[*i].as_slice()).or(lignes.first().map(Vec::as_slice));
    appliquer_choix(&mut colonnes, choix, ligne_titres)?;
    let Some(col_adv) = colonnes.adversaire else {
        let premiere = lignes.first().map(|l| l.join(" | ")).unwrap_or_default();
        return Err(format!(
            "colonne des adversaires introuvable. Première ligne lue : « {premiere} ».\n\
             Indique les colonnes à la main, ex. : adversaire=A difficulte=B conseils=F+G"
        ));
    };

    let case = |l: &[String], i: Option<usize>| i.and_then(|i| l.get(i)).map_or(String::new(), |s| s.trim().to_string());
    let mut import = Import {
        fiche: Fiche {
            champion: champion.to_string(),
            auteur: auteur.to_string(),
            source: source_partageable(source),
            lignes: Vec::new(),
        },
        ..Import::default()
    };
    for l in lignes.iter().skip(debut) {
        let case_adv = case(l, Some(col_adv));
        if case_adv.is_empty() {
            continue; // ligne vide ou séparateur visuel
        }
        let ids = noms.resoudre_case(&case_adv);
        if ids.is_empty() {
            import.nb_ignorees += 1;
            if import.ignorees.len() < 10 {
                import.ignorees.push(case_adv);
            }
            continue;
        }
        let conseils: Vec<String> =
            colonnes.conseils.iter().map(|&i| case(l, Some(i))).filter(|c| !c.is_empty()).collect();
        let modele = Conseil {
            adversaire: String::new(),
            difficulte: case(l, colonnes.difficulte),
            runes: case(l, colonnes.runes),
            sorts: case(l, colonnes.sorts),
            depart: case(l, colonnes.depart),
            conseils: conseils.join("\n"),
        };
        for id in ids {
            import.fiche.lignes.push(Conseil { adversaire: id, ..modele.clone() });
        }
    }
    if import.fiche.lignes.is_empty() {
        return Err("aucune ligne de matchup reconnue (les adversaires doivent être des noms de champions)".into());
    }
    echelle_difficulte(&mut import.fiche.lignes);
    Ok(import)
}

/// Une fiche note souvent la difficulté par un simple nombre (« 5 »). Sur quelle
/// échelle ? On regarde TOUTE la colonne : un nombre au-dessus de 5 = notes sur 10,
/// sinon sur 5. On ajoute alors « /10 » ou « /5 » aux nombres seuls, pour que la
/// lecture soit la même pour toutes les lignes (un 5 sur 10 reste « moyen »).
fn echelle_difficulte(lignes: &mut [Conseil]) {
    let nombre = |t: &str| t.trim().replace(',', ".").parse::<f32>().ok().filter(|x| *x >= 0.0);
    let max = lignes.iter().filter_map(|c| nombre(&c.difficulte)).fold(0.0f32, f32::max);
    if max <= 0.0 || max > 10.0 {
        return;
    }
    let echelle = if max > 5.0 { "/10" } else { "/5" };
    for c in lignes.iter_mut() {
        if nombre(&c.difficulte).is_some() {
            c.difficulte = format!("{}{echelle}", c.difficulte.trim());
        }
    }
}

/// Ce qu'on garde de l'origine d'une fiche : le lien s'il y en a un, sinon
/// seulement le NOM du fichier (« C:\Users\Jean\zed.csv » -> « zed.csv ») :
/// la fiche se partage, le nom du compte Windows ne doit pas partir avec.
fn source_partageable(source: &str) -> String {
    let s = source.trim();
    if s.starts_with("https://") || s.starts_with("http://") {
        return s.to_string();
    }
    s.rsplit(['/', '\\']).next().unwrap_or(s).to_string()
}

/// Ré-import d'une fiche au format stat-traque (venue d'un ami, peut-être modifiée
/// à la main) : on ne fait PAS confiance à son contenu. Le champion et chaque
/// adversaire sont ramenés à un identifiant Data Dragon connu (sinon la ligne est
/// écartée), l'auteur est nettoyé. Le champion sert au nom de fichier : jamais de
/// « ../ » ni de chemin absolu possible.
pub fn reconnaitre_fiche(mut f: Fiche, noms: &Noms) -> Result<Import, String> {
    f.champion = noms.resoudre(&f.champion).ok_or_else(|| format!("champion « {} » inconnu", f.champion))?.to_string();
    f.auteur = f.auteur.trim().to_string();
    if f.auteur.is_empty() {
        return Err("l'auteur de la fiche est obligatoire".into());
    }
    let mut import = Import::default();
    for mut c in std::mem::take(&mut f.lignes) {
        match noms.resoudre(&c.adversaire) {
            Some(id) => {
                c.adversaire = id.to_string();
                f.lignes.push(c);
            }
            None => {
                import.nb_ignorees += 1;
                if import.ignorees.len() < 10 {
                    import.ignorees.push(c.adversaire);
                }
            }
        }
    }
    if f.lignes.is_empty() {
        return Err("aucune ligne de matchup reconnue".into());
    }
    import.fiche = f;
    Ok(import)
}

// ---------- Format ouvert : écriture et lecture ----------

/// Une case dans notre TSV : tabulations et retours à la ligne échappés.
fn echapper(texte: &str) -> String {
    texte.replace('\\', "\\\\").replace('\t', "\\t").replace('\n', "\\n")
}

fn desechapper(texte: &str) -> String {
    if !texte.contains('\\') {
        return texte.to_string();
    }
    let mut sortie = String::with_capacity(texte.len());
    let mut chars = texte.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            sortie.push(c);
            continue;
        }
        match chars.next() {
            Some('n') => sortie.push('\n'),
            Some('t') => sortie.push('\t'),
            Some(autre) => sortie.push(autre), // `\\` -> `\`
            None => sortie.push('\\'),
        }
    }
    sortie
}

/// Le texte de la fiche dans notre format ouvert.
pub fn ecrire_fiche(f: &Fiche) -> String {
    let mut t = format!(
        "{ENTETE_FORMAT}\n#champion\t{}\n#auteur\t{}\n#source\t{}\n",
        echapper(&f.champion),
        echapper(&f.auteur),
        echapper(&f.source)
    );
    t.push_str(&Champ::TOUS.map(Champ::nom).join("\t"));
    t.push('\n');
    for c in &f.lignes {
        let cases = [&c.adversaire, &c.difficulte, &c.runes, &c.sorts, &c.depart, &c.conseils];
        t.push_str(&cases.map(|s| echapper(s)).join("\t"));
        t.push('\n');
    }
    t
}

/// Lit une fiche au format ouvert, ligne par ligne (`BufRead` : en flux).
/// `filtre` : si donné, ne garde que les lignes de cet adversaire (lecture d'un
/// matchup en champ select : on ne garde en RAM que ce qui sera affiché).
/// Les lignes abîmées sont ignorées ; `None` si ce n'est pas notre format.
pub fn lire_fiche(lecteur: impl BufRead, filtre: Option<&str>) -> Option<Fiche> {
    let mut lignes = lecteur.lines().map_while(Result::ok);
    if lignes.next()?.trim_start_matches('\u{feff}').trim() != ENTETE_FORMAT {
        return None;
    }
    let mut f = Fiche::default();
    let mut titres_vus = false;
    for l in lignes {
        if let Some(meta) = l.strip_prefix('#') {
            let (cle, valeur) = meta.split_once('\t').unwrap_or((meta, ""));
            let valeur = desechapper(valeur.trim_end_matches('\r'));
            match cle {
                "champion" => f.champion = valeur,
                "auteur" => f.auteur = valeur,
                "source" => f.source = valeur,
                _ => {} // métadonnée d'une version future : ignorée
            }
            continue;
        }
        if l.trim().is_empty() {
            continue;
        }
        if !titres_vus {
            titres_vus = true;
            // La ligne de titres (ordre fixe en version 1). Si quelqu'un l'a effacée
            // à la main, cette 1re ligne est déjà un matchup : on la garde.
            if l.starts_with("adversaire\t") || l.trim_end() == "adversaire" {
                continue;
            }
        }
        let mut cases = l.trim_end_matches('\r').split('\t');
        let Some(adversaire) = cases.next().filter(|a| !a.is_empty()) else { continue };
        if filtre.is_some_and(|cible| cible != adversaire) {
            continue;
        }
        let mut suivante = || cases.next().map(desechapper).unwrap_or_default();
        f.lignes.push(Conseil {
            adversaire: desechapper(adversaire),
            difficulte: suivante(),
            runes: suivante(),
            sorts: suivante(),
            depart: suivante(),
            conseils: suivante(),
        });
    }
    (!f.champion.is_empty() && !f.auteur.is_empty()).then_some(f)
}

/// Morceau de nom de fichier sûr pour l'auteur : « Zed King ! » -> « zed-king ».
fn nom_fichier_auteur(auteur: &str) -> String {
    let mut s = String::new();
    for c in auteur.chars().map(sans_accent).flat_map(char::to_lowercase) {
        if c.is_ascii_alphanumeric() {
            s.push(c);
        } else if !s.ends_with('-') && !s.is_empty() {
            s.push('-');
        }
    }
    let s: String = s.trim_end_matches('-').chars().take(40).collect();
    if s.is_empty() { "auteur".to_string() } else { s }
}

/// Empreinte courte (FNV-1a 32 bits) du nom EXACT de l'auteur : deux auteurs
/// différents (« Zed.King » / « Zed King », pseudos coréens...) n'ont jamais le
/// même fichier, et le même auteur retombe toujours sur le sien.
fn empreinte(texte: &str) -> u32 {
    texte.bytes().fold(0x811c_9dc5u32, |h, b| (h ^ u32::from(b)).wrapping_mul(0x0100_0193))
}

/// Chemin du fichier d'une fiche : `<Champion>__<auteur>-<empreinte>.tsv`.
/// Ré-importer la fiche d'un même auteur pour un même champion la REMPLACE.
/// Le champion est filtré (lettres et chiffres ASCII) : le fichier reste dans `dossier`.
pub fn chemin_fiche(dossier: &Path, champion: &str, auteur: &str) -> PathBuf {
    let champion: String = champion.chars().filter(char::is_ascii_alphanumeric).collect();
    dossier.join(format!("{champion}__{}-{:08x}.tsv", nom_fichier_auteur(auteur), empreinte(auteur.trim())))
}

/// Enregistre la fiche (écriture atomique : fichier temporaire puis renommage).
pub fn sauver(dossier: &Path, f: &Fiche) -> std::io::Result<PathBuf> {
    std::fs::create_dir_all(dossier)?;
    let chemin = chemin_fiche(dossier, &f.champion, &f.auteur);
    let temporaire = chemin.with_extension(format!("tsv.{}.tmp", std::process::id()));
    std::fs::write(&temporaire, ecrire_fiche(f))?;
    if let Err(e) = std::fs::rename(&temporaire, &chemin) {
        let _ = std::fs::remove_file(&temporaire); // pas de fichier temporaire oublié
        return Err(e);
    }
    Ok(chemin)
}

/// Dossier des fiches : `%APPDATA%\stat-traque\matchups\`.
pub fn dossier() -> PathBuf {
    crate::stockage::dossier_app().join("matchups")
}

/// Les fichiers de fiche d'un champion joué (ou de tous si `None`), triés par nom.
fn fichiers(dossier: &Path, champion: Option<&str>) -> Vec<PathBuf> {
    let prefixe = champion.map(|c| format!("{c}__"));
    let Ok(entrees) = std::fs::read_dir(dossier) else { return Vec::new() };
    let mut v: Vec<PathBuf> = entrees
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|x| x == "tsv"))
        .filter(|p| {
            let nom = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
            prefixe.as_ref().is_none_or(|pre| nom.starts_with(pre.as_str()))
        })
        .collect();
    v.sort();
    v
}

/// Ce que disent les fiches importées sur `champion` contre `adversaire`
/// (identifiants Data Dragon). Lecture en flux des seuls fichiers de ce champion.
/// C'est la fonction qu'appellera l'affichage en champ select (F35).
pub fn conseils_pour(dossier: &Path, champion: &str, adversaire: &str) -> Vec<ConseilCredite> {
    let mut v = Vec::new();
    for chemin in fichiers(dossier, Some(champion)) {
        let Ok(fichier) = std::fs::File::open(&chemin) else { continue };
        let Some(f) = lire_fiche(BufReader::new(fichier), Some(adversaire)) else { continue };
        if f.champion != champion {
            continue; // fichier renommé à la main : on se fie à son contenu
        }
        for conseil in f.lignes {
            v.push(ConseilCredite { auteur: f.auteur.clone(), source: f.source.clone(), conseil });
        }
    }
    v
}

// ---------- Google Sheets ----------

/// Lien d'export CSV d'un Google Sheet à partir du lien copié dans le navigateur :
/// `https://docs.google.com/spreadsheets/d/<ID>/edit#gid=123`
///   -> `https://docs.google.com/spreadsheets/d/<ID>/export?format=csv&gid=123`.
/// Les liens déjà en CSV (`.../export?format=csv`, `.../pub?output=csv`) sont gardés.
/// `None` si ce n'est pas un lien Google Sheets.
pub fn lien_export_google(lien: &str) -> Option<String> {
    let lien = lien.trim();
    let reste = lien.strip_prefix("https://docs.google.com/spreadsheets/d/")?;
    if lien.contains("format=csv") || lien.contains("output=csv") {
        return Some(lien.to_string());
    }
    // Lien « Publier sur le web » : `/d/e/<ID>/pubhtml?gid=0` -> `/d/e/<ID>/pub?output=csv&gid=0`.
    if let Some(publie) = reste.strip_prefix("e/") {
        let id: String = publie.chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_').collect();
        if id.is_empty() {
            return None;
        }
        let mut export = format!("https://docs.google.com/spreadsheets/d/e/{id}/pub?output=csv");
        if let Some(gid) = gid_du_lien(lien) {
            export.push_str(&format!("&gid={gid}"));
        }
        return Some(export);
    }
    let id: String = reste.chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_').collect();
    if id.is_empty() {
        return None;
    }
    let mut export = format!("https://docs.google.com/spreadsheets/d/{id}/export?format=csv");
    if let Some(gid) = gid_du_lien(lien) {
        export.push_str(&format!("&gid={gid}"));
    }
    Some(export)
}

/// L'onglet (`gid`) d'un lien Google Sheets : après `gid=`, dans `?gid=` ou `#gid=`.
fn gid_du_lien(lien: &str) -> Option<String> {
    let (_, g) = lien.split_once("gid=")?;
    let gid: String = g.chars().take_while(char::is_ascii_digit).collect();
    (!gid.is_empty()).then_some(gid)
}

/// Télécharge un CSV (une seule fois, à l'import ; ce n'est pas l'API Riot,
/// donc pas de limiteur). Taille bornée à `TAILLE_MAX`.
fn telecharger(lien: &str) -> Result<String, String> {
    let reponse = crate::http::internet().get(lien).call().map_err(|e| match e {
        ureq::Error::Status(401 | 403, _) => {
            "accès refusé : le tableau doit être partagé « Tous les utilisateurs disposant du lien »".to_string()
        }
        ureq::Error::Status(404, _) => "tableau introuvable (lien ou onglet faux ?)".to_string(),
        autre => format!("téléchargement impossible : {autre}"),
    })?;
    let type_contenu = reponse.content_type().to_string();
    // Lu en octets (une coupure à 2 Mo peut tomber au milieu d'un caractère).
    let mut octets = Vec::new();
    reponse
        .into_reader()
        .take(TAILLE_MAX + 1)
        .read_to_end(&mut octets)
        .map_err(|e| format!("lecture impossible : {e}"))?;
    if octets.len() as u64 > TAILLE_MAX {
        return Err("fichier trop gros pour une fiche (plus de 2 Mo)".into());
    }
    let texte = String::from_utf8_lossy(&octets).into_owned();
    if type_contenu.contains("html") {
        return Err("Google a renvoyé une page web au lieu du CSV : le tableau est-il partagé par lien ?".into());
    }
    Ok(texte)
}

fn lire_fichier(chemin: &str) -> Result<String, String> {
    let fichier = std::fs::File::open(chemin).map_err(|e| format!("{chemin} : {e}"))?;
    let mut octets = Vec::new();
    fichier.take(TAILLE_MAX + 1).read_to_end(&mut octets).map_err(|e| format!("{chemin} : {e}"))?;
    if octets.len() as u64 > TAILLE_MAX {
        return Err("fichier trop gros pour une fiche (plus de 2 Mo)".into());
    }
    // Excel enregistre parfois en Windows-1252 : on lit quand même (caractères
    // inconnus remplacés) plutôt que de refuser le fichier.
    Ok(String::from_utf8(octets).unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned()))
}

// ---------- Commandes `stat-traque matchup ...` ----------

pub const AIDE: &str = "Fiches matchup (savoir des OTP) :
  stat-traque matchup importer <fichier.csv | lien Google Sheet> <Champion> <Auteur> [champ=COLONNE ...]
      importe un tableau ; colonnes devinées d'après leurs titres, ou forcées :
      adversaire=A difficulte=B runes=C sorts=D depart=E conseils=F+G
      (lettre du tableur, numéro à partir de 1, ou titre exact)
  stat-traque matchup importer <fiche.tsv>   ré-importe une fiche partagée (format stat-traque)
  stat-traque matchup liste                  les fiches importées
  stat-traque matchup <Champion> <Adversaire>  affiche ce que disent les fiches";

/// Point d'entrée de `stat-traque matchup ...` (voir `AIDE`).
pub fn commande(args: &[&str]) {
    let Some(donnees) = crate::ddragon::charger_cache() else {
        println!("Données du patch absentes : lance stat-traque une fois avec internet.");
        return;
    };
    let noms = Noms::depuis_donnees(&donnees);
    match args {
        ["importer", source, reste @ ..] => commande_importer(source, reste, &noms),
        ["liste"] => commande_liste(&noms),
        [champion, adversaire] => commande_afficher(champion, adversaire, &noms),
        _ => println!("{AIDE}"),
    }
}

fn commande_importer(source: &str, reste: &[&str], noms: &Noms) {
    let texte = match lien_export_google(source) {
        Some(lien) => {
            println!("Téléchargement du tableau…");
            telecharger(&lien)
        }
        None if source.starts_with("http://") || source.starts_with("https://") => {
            Err("seuls les liens Google Sheets (ou un fichier CSV) sont acceptés".to_string())
        }
        None => lire_fichier(source),
    };
    let texte = match texte {
        Ok(t) => t,
        Err(e) => return println!("Import impossible : {e}"),
    };
    // Fiche déjà au format stat-traque (partagée par un ami) : auteur et contenu gardés.
    let premiere = texte.trim_start_matches('\u{feff}').lines().next().unwrap_or("").trim();
    if premiere.starts_with("#stat-traque matchups") {
        if premiere != ENTETE_FORMAT {
            return println!("Import impossible : fiche d'une version plus récente de stat-traque ({premiere}).");
        }
        let Some(f) = lire_fiche(texte.as_bytes(), None) else {
            return println!("Import impossible : fiche stat-traque abîmée (champion ou auteur manquant).");
        };
        return match reconnaitre_fiche(f, noms) {
            Ok(i) => enregistrer(&i.fiche, noms, i.nb_ignorees, &i.ignorees),
            Err(e) => println!("Import impossible : {e}"),
        };
    }
    let [champion, auteur, choix @ ..] = reste else {
        return println!("Il faut le champion joué et l'auteur de la fiche.\n\n{AIDE}");
    };
    match importer_csv(&texte, champion, auteur, source, choix, noms) {
        Ok(i) => enregistrer(&i.fiche, noms, i.nb_ignorees, &i.ignorees),
        Err(e) => println!("Import impossible : {e}"),
    }
}

fn enregistrer(f: &Fiche, noms: &Noms, nb_ignorees: usize, ignorees: &[String]) {
    match sauver(&dossier(), f) {
        Ok(chemin) => {
            println!(
                "Fiche {} de {} : {} matchups importés -> {}",
                noms.nom(&f.champion),
                f.auteur,
                f.lignes.len(),
                chemin.display()
            );
            if nb_ignorees > 0 {
                let pluriel = if nb_ignorees > 1 { "s" } else { "" };
                println!(
                    "{nb_ignorees} ligne{pluriel} ignorée{pluriel} (adversaire non reconnu), ex. : {}",
                    ignorees.join(", ")
                );
            }
        }
        Err(e) => println!("Enregistrement impossible : {e}"),
    }
}

fn commande_liste(noms: &Noms) {
    let d = dossier();
    let fichiers = fichiers(&d, None);
    if fichiers.is_empty() {
        return println!("Aucune fiche importée (dossier {}).", d.display());
    }
    for chemin in fichiers {
        let Ok(fichier) = std::fs::File::open(&chemin) else { continue };
        // On ne garde aucune ligne (filtre impossible) : seulement l'en-tête.
        if let Some(f) = lire_fiche(BufReader::new(fichier), Some("")) {
            println!("{} — fiche de {}  ({})", noms.nom(&f.champion), f.auteur, chemin.display());
        }
    }
}

fn commande_afficher(champion: &str, adversaire: &str, noms: &Noms) {
    let (Some(c), Some(a)) = (noms.resoudre(champion), noms.resoudre(adversaire)) else {
        return println!("Champion inconnu : « {champion} » ou « {adversaire} ».");
    };
    let trouves = conseils_pour(&dossier(), c, a);
    if trouves.is_empty() {
        return println!("Aucune fiche pour {} contre {}.", noms.nom(c), noms.nom(a));
    }
    for t in trouves {
        println!("{}", texte_conseil(&t, noms.nom(c), noms.nom(a)));
    }
}

/// Texte affiché d'un conseil (séparé pour les tests). L'auteur est toujours crédité.
pub fn texte_conseil(t: &ConseilCredite, champion: &str, adversaire: &str) -> String {
    let c = &t.conseil;
    let mut s = format!("{champion} contre {adversaire} — fiche de {}", t.auteur);
    if !t.source.is_empty() {
        s.push_str(&format!(" (source : {})", t.source));
    }
    if !c.difficulte.is_empty() {
        let d = Difficulte::depuis_texte(&c.difficulte).texte();
        // Le texte de l'auteur entre parenthèses, sauf s'il dit déjà la même chose.
        if normaliser(d) == normaliser(&c.difficulte) {
            s.push_str(&format!("\n  Difficulté : {d}"));
        } else {
            s.push_str(&format!("\n  Difficulté : {d} ({})", c.difficulte));
        }
    }
    for (titre, valeur) in [("Runes", &c.runes), ("Sorts", &c.sorts), ("Départ", &c.depart)] {
        if !valeur.is_empty() {
            s.push_str(&format!("\n  {titre} : {valeur}"));
        }
    }
    if !c.conseils.is_empty() {
        s.push_str("\n  Conseils :");
        for l in c.conseils.lines().filter(|l| !l.trim().is_empty()) {
            s.push_str(&format!("\n    {}", l.trim()));
        }
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    fn noms() -> Noms {
        Noms::depuis_liste([
            ("Zed", "Zed"),
            ("Ahri", "Ahri"),
            ("Syndra", "Syndra"),
            ("MonkeyKing", "Wukong"),
            ("Kaisa", "Kai'Sa"),
            ("Nunu", "Nunu et Willump"),
            ("MasterYi", "Maître Yi"),
            ("MissFortune", "Miss Fortune"),
            ("TwistedFate", "Twisted Fate"),
            ("Leblanc", "LeBlanc"),
        ])
    }

    #[test]
    fn noms_tolerants() {
        let n = noms();
        assert_eq!(n.resoudre("wukong"), Some("MonkeyKing"));
        assert_eq!(n.resoudre("MonkeyKing"), Some("MonkeyKing"));
        assert_eq!(n.resoudre("Kai'Sa"), Some("Kaisa"));
        assert_eq!(n.resoudre("KAISA "), Some("Kaisa"));
        assert_eq!(n.resoudre("Maitre Yi"), Some("MasterYi"));
        assert_eq!(n.resoudre("Master Yi"), Some("MasterYi"));
        assert_eq!(n.resoudre("Nunu & Willump"), Some("Nunu"));
        assert_eq!(n.resoudre("MF"), Some("MissFortune"));
        assert_eq!(n.resoudre("tf"), Some("TwistedFate"));
        assert_eq!(n.resoudre("LB"), Some("Leblanc"));
        // Surnom dont le champion n'est pas dans le patch : ignoré.
        assert_eq!(n.resoudre("gp"), None);
        assert_eq!(n.resoudre("Ahrii"), None);
        assert_eq!(n.resoudre(""), None);
        assert_eq!(n.nom("MonkeyKing"), "Wukong");
        assert_eq!(n.nom("Inconnu"), "Inconnu");
    }

    #[test]
    fn case_a_plusieurs_adversaires() {
        let n = noms();
        assert_eq!(n.resoudre_case("Ahri / Syndra"), vec!["Ahri", "Syndra"]);
        assert_eq!(n.resoudre_case("Ahri, Wukong"), vec!["Ahri", "MonkeyKing"]);
        // Un morceau inconnu : toute la ligne est ignorée.
        assert!(n.resoudre_case("Ahri / Truc").is_empty());
        assert!(n.resoudre_case("EARLY GAME").is_empty());
    }

    #[test]
    fn csv_rfc4180() {
        let t = "\u{feff}a,b,c\r\n\"x, y\",\"il dit \"\"non\"\"\",\"ligne 1\r\nligne 2\"\r\n,,\nfin";
        let l = lire_csv(t);
        assert_eq!(l.len(), 4);
        assert_eq!(l[0], vec!["a", "b", "c"]);
        assert_eq!(l[1], vec!["x, y", "il dit \"non\"", "ligne 1\nligne 2"]);
        assert_eq!(l[2], vec!["", "", ""]);
        assert_eq!(l[3], vec!["fin"]);
    }

    #[test]
    fn csv_point_virgule_et_tabulation() {
        assert_eq!(lire_csv("a;b;c\n1,5;2;3\n")[1], vec!["1,5", "2", "3"]);
        assert_eq!(lire_csv("a\tb\nc, d\te\n")[1], vec!["c, d", "e"]);
    }

    #[test]
    fn difficultes() {
        use Difficulte::*;
        assert_eq!(Difficulte::depuis_texte("7/10"), Moyenne);
        assert_eq!(Difficulte::depuis_texte("8 / 10"), Difficile);
        assert_eq!(Difficulte::depuis_texte("10/10"), Extreme);
        assert_eq!(Difficulte::depuis_texte("2"), Facile);
        assert_eq!(Difficulte::depuis_texte("4"), Difficile);
        assert_eq!(Difficulte::depuis_texte("9"), Difficile);
        assert_eq!(Difficulte::depuis_texte("2,5/5"), Moyenne);
        assert_eq!(Difficulte::depuis_texte("Hard"), Difficile);
        assert_eq!(Difficulte::depuis_texte("Très difficile"), Extreme);
        assert_eq!(Difficulte::depuis_texte("Défavorable"), Difficile);
        assert_eq!(Difficulte::depuis_texte("Favorable"), Facile);
        assert_eq!(Difficulte::depuis_texte("Free win"), Facile);
        assert_eq!(Difficulte::depuis_texte("Skill matchup"), Moyenne);
        assert_eq!(Difficulte::depuis_texte(""), Inconnue);
        assert_eq!(Difficulte::depuis_texte("???"), Inconnue);
        // Nombre hors échelle : lu comme du texte (inconnu).
        assert_eq!(Difficulte::depuis_texte("12/10"), Inconnue);
        // Mots entiers seulement : pas de contresens.
        assert_eq!(Difficulte::depuis_texte("Évitez les trades"), Inconnue);
        assert_eq!(Difficulte::depuis_texte("Close matchup"), Inconnue);
        assert_eq!(Difficulte::depuis_texte("Hard counter"), Difficile);
        assert_eq!(Difficulte::depuis_texte("very hard"), Extreme);
    }

    /// Un tableau comme ceux des OTP : titre au-dessus, section, cases à plusieurs lignes,
    /// deux colonnes de conseils, une faute de frappe.
    const TABLEAU: &str = "FICHE ZED — saison 2026,,,,,,\n\
        ,,,,,,\n\
        Matchup,Difficulty,Runes,Summoner spells,Starting item,Early game,Tips\n\
        MID LANE,,,,,,\n\
        Ahri,7/10,Électrocution,Flash / Ignite,Long Sword,\"Attends son charme\nPuis all-in\",Ne pas trade lvl 1\n\
        Wukong,Easy,Conquérant,Flash / TP,Doran,,\n\
        Ahrri,5,,,,,\n\
        \"Syndra / Kai'Sa\",Hard,,,,Joue safe,\n";

    #[test]
    fn import_colonnes_devinees() {
        let i = importer_csv(TABLEAU, "zed", " Zedking ", "zed.csv", &[], &noms()).unwrap();
        let f = &i.fiche;
        assert_eq!((f.champion.as_str(), f.auteur.as_str(), f.source.as_str()), ("Zed", "Zedking", "zed.csv"));
        let adv: Vec<&str> = f.lignes.iter().map(|c| c.adversaire.as_str()).collect();
        assert_eq!(adv, ["Ahri", "MonkeyKing", "Syndra", "Kaisa"]);
        let ahri = &f.lignes[0];
        assert_eq!(ahri.difficulte, "7/10");
        assert_eq!(ahri.runes, "Électrocution");
        assert_eq!(ahri.sorts, "Flash / Ignite");
        assert_eq!(ahri.depart, "Long Sword");
        // Les deux colonnes de conseils réunies, retour à la ligne gardé.
        assert_eq!(ahri.conseils, "Attends son charme\nPuis all-in\nNe pas trade lvl 1");
        assert_eq!(f.lignes[2].conseils, "Joue safe");
        // « MID LANE » (section) et « Ahrri » (faute) : signalés, pas inventés.
        assert_eq!(i.nb_ignorees, 2);
        assert_eq!(i.ignorees, ["MID LANE", "Ahrri"]);
    }

    #[test]
    fn import_colonnes_forcees() {
        // Pas de titres reconnaissables : l'utilisateur dit où sont les colonnes.
        let t = "x;y;z\nAhri;Hard;garde ton W\nZed;;miroir\n";
        let i = importer_csv(t, "Syndra", "Moi", "", &["adversaire=A", "difficulte=2", "conseils=C"], &noms()).unwrap();
        assert_eq!(i.fiche.lignes.len(), 2);
        assert_eq!(i.fiche.lignes[0].difficulte, "Hard");
        assert_eq!(i.fiche.lignes[1].conseils, "miroir");
        assert_eq!(i.nb_ignorees, 1); // la ligne « x;y;z »
        // Par titre exact, par-dessus la détection.
        let i = importer_csv(TABLEAU, "Zed", "Z", "", &["conseils=Tips"], &noms()).unwrap();
        assert_eq!(i.fiche.lignes[0].conseils, "Ne pas trade lvl 1");
    }

    #[test]
    fn import_erreurs() {
        let n = noms();
        assert!(importer_csv(TABLEAU, "Zed", "  ", "", &[], &n).unwrap_err().contains("auteur"));
        assert!(importer_csv(TABLEAU, "Personne", "Z", "", &[], &n).unwrap_err().contains("inconnu"));
        assert!(importer_csv("a,b\n1,2\n", "Zed", "Z", "", &[], &n).unwrap_err().contains("introuvable"));
        assert!(importer_csv(TABLEAU, "Zed", "Z", "", &["conseils"], &n).is_err());
        assert!(importer_csv(TABLEAU, "Zed", "Z", "", &["vitesse=A"], &n).is_err());
        assert!(importer_csv(TABLEAU, "Zed", "Z", "", &["conseils=0"], &n).is_err());
        assert!(importer_csv("Adversaire,Conseils\nRien,x\n", "Zed", "Z", "", &[], &n).unwrap_err().contains("aucune"));
    }

    #[test]
    fn references_de_colonnes() {
        assert_eq!(lire_reference("A", None), Ok(0));
        assert_eq!(lire_reference("f", None), Ok(5));
        assert_eq!(lire_reference("AA", None), Ok(26));
        assert_eq!(lire_reference("3", None), Ok(2));
        let titres = vec!["Matchup".to_string(), "Mes notes".to_string()];
        assert_eq!(lire_reference("mes notes", Some(&titres)), Ok(1));
        assert!(lire_reference("Autre", Some(&titres)).is_err());
    }

    #[test]
    fn format_ouvert_aller_retour() {
        let i = importer_csv(TABLEAU, "Zed", "Zed King", "https://exemple\tavec tab", &[], &noms()).unwrap();
        let mut f = i.fiche;
        f.lignes[1].conseils = "barre \\ oblique\tet tab".into();
        let texte = ecrire_fiche(&f);
        assert!(texte.starts_with(ENTETE_FORMAT));
        // Une ligne par matchup, aucune tabulation ni retour à la ligne « nu » dans une case.
        assert_eq!(texte.lines().count(), 5 + f.lignes.len());
        assert!(texte.lines().skip(4).all(|l| l.split('\t').count() == 6));
        let relu = lire_fiche(texte.as_bytes(), None).unwrap();
        assert_eq!(relu, f);
        // Filtre sur un adversaire : seulement ses lignes.
        let ahri = lire_fiche(texte.as_bytes(), Some("Ahri")).unwrap();
        assert_eq!(ahri.lignes.len(), 1);
        assert_eq!(ahri.auteur, "Zed King");
        // Pas notre format, ou auteur manquant : refusé.
        assert!(lire_fiche("adversaire\tconseils\n".as_bytes(), None).is_none());
        assert!(lire_fiche(format!("{ENTETE_FORMAT}\n#champion\tZed\n").as_bytes(), None).is_none());
    }

    #[test]
    fn fichier_de_fiche_abime_ou_futur() {
        // Fins de ligne Windows, métadonnée inconnue, ligne vide, ligne courte.
        let t = format!(
            "{ENTETE_FORMAT}\r\n#champion\tZed\r\n#auteur\tZ\r\n#langue\tfr\r\nadversaire\tdifficulte\r\n\r\nAhri\tHard\r\n"
        );
        let f = lire_fiche(t.as_bytes(), None).unwrap();
        assert_eq!(f.lignes.len(), 1);
        assert_eq!(f.lignes[0].difficulte, "Hard");
        assert_eq!(f.lignes[0].conseils, "");
        // Ligne de titres effacée à la main, ligne vide avant : rien de perdu ni d'inventé.
        let t = format!("{ENTETE_FORMAT}\n#champion\tZed\n#auteur\tZ\n\nAhri\tHard\nSyndra\t\n");
        let f = lire_fiche(t.as_bytes(), None).unwrap();
        let adv: Vec<&str> = f.lignes.iter().map(|c| c.adversaire.as_str()).collect();
        assert_eq!(adv, ["Ahri", "Syndra"]);
    }

    #[test]
    fn noms_de_fichier() {
        assert_eq!(nom_fichier_auteur("Zed King !"), "zed-king");
        assert_eq!(nom_fichier_auteur("Élodie"), "elodie");
        assert_eq!(nom_fichier_auteur("../../x"), "x");
        assert_eq!(nom_fichier_auteur("!!!"), "auteur");
        let c = chemin_fiche(Path::new("d"), "Zed", "Zed King");
        assert_eq!(c, Path::new("d").join(format!("Zed__zed-king-{:08x}.tsv", empreinte("Zed King"))));
        // Deux auteurs qui donnent le même morceau de nom : deux fichiers différents.
        assert_ne!(chemin_fiche(Path::new("d"), "Zed", "Zed.King"), c);
        assert_ne!(chemin_fiche(Path::new("d"), "Zed", "제드장인"), chemin_fiche(Path::new("d"), "Zed", "天才Zed"));
        // Même auteur (espaces autour) : même fichier, donc remplacé au ré-import.
        assert_eq!(chemin_fiche(Path::new("d"), "Zed", " Zed King "), c);
        // Champion piégé : le fichier reste dans le dossier.
        assert_eq!(chemin_fiche(Path::new("d"), "../../Zed", "x").parent(), Some(Path::new("d")));
        assert_eq!(chemin_fiche(Path::new("d"), "/Zed", "x").parent(), Some(Path::new("d")));
    }

    #[test]
    fn reimport_tsv_sans_confiance() {
        let n = noms();
        let f = Fiche {
            champion: "../../zed".into(),
            auteur: "  Ami ".into(),
            source: String::new(),
            lignes: vec![
                Conseil { adversaire: "Wukong".into(), ..Conseil::default() },
                Conseil { adversaire: "Personne".into(), ..Conseil::default() },
            ],
        };
        let i = reconnaitre_fiche(f.clone(), &n).unwrap();
        assert_eq!(i.fiche.champion, "Zed");
        assert_eq!(i.fiche.auteur, "Ami");
        assert_eq!(i.fiche.lignes.len(), 1);
        assert_eq!(i.fiche.lignes[0].adversaire, "MonkeyKing");
        assert_eq!(i.ignorees, ["Personne"]);
        let mut sans_champion = f.clone();
        sans_champion.champion = "Truc".into();
        assert!(reconnaitre_fiche(sans_champion, &n).is_err());
        let mut sans_auteur = f;
        sans_auteur.auteur = "  ".into();
        assert!(reconnaitre_fiche(sans_auteur, &n).is_err());
    }

    #[test]
    fn source_sans_chemin_personnel() {
        assert_eq!(source_partageable("C:\\Users\\Jean\\Downloads\\zed.csv"), "zed.csv");
        assert_eq!(source_partageable("/home/jean/zed.csv"), "zed.csv");
        assert_eq!(source_partageable("zed.csv"), "zed.csv");
        let lien = "https://docs.google.com/spreadsheets/d/x/edit";
        assert_eq!(source_partageable(lien), lien);
    }

    #[test]
    fn excel_francais_virgules_dans_les_conseils() {
        // `;` entre les colonnes, virgules NON protégées dans les conseils.
        let t = "Adversaire;Difficulté;Conseils\n\
                 Ahri;3;Recule, attends le 6, puis all-in, garde ton W, ward, trade court\n\
                 Syndra;4;Joue safe\n";
        assert_eq!(deviner_separateur(t), ';');
        let i = importer_csv(t, "Zed", "Z", "", &[], &noms()).unwrap();
        assert_eq!(i.fiche.lignes.len(), 2);
        assert!(i.fiche.lignes[0].conseils.starts_with("Recule, attends"));
    }

    #[test]
    fn echelle_de_la_colonne() {
        // Fiche notée sur 10 : le 5 est « moyen », pas « extrême ».
        let t = "Matchup,Diff\nAhri,5\nSyndra,8\nZed,\"7,5\"\nWukong,Hard\n";
        let i = importer_csv(t, "Zed", "Z", "", &[], &noms()).unwrap();
        let d: Vec<&str> = i.fiche.lignes.iter().map(|c| c.difficulte.as_str()).collect();
        assert_eq!(d, ["5/10", "8/10", "7,5/10", "Hard"]);
        assert_eq!(Difficulte::depuis_texte(d[0]), Difficulte::Moyenne);
        // Fiche notée sur 5.
        let t = "Matchup,Diff\nAhri,5\nSyndra,2\n";
        let i = importer_csv(t, "Zed", "Z", "", &[], &noms()).unwrap();
        assert_eq!(i.fiche.lignes[0].difficulte, "5/5");
    }

    #[test]
    fn titres_composes() {
        // « Matchup difficulty » avant « Champion » : c'est la difficulté, pas l'adversaire.
        let t = "Matchup difficulty,Champion,Matchup tips,Niveau 6\nHard,Ahri,esquive,all-in\n";
        let i = importer_csv(t, "Zed", "Z", "", &[], &noms()).unwrap();
        let c = &i.fiche.lignes[0];
        assert_eq!((c.adversaire.as_str(), c.difficulte.as_str(), c.conseils.as_str()), ("Ahri", "Hard", "esquive"));
        // Colonne forcée par un titre de 2 lettres : le titre gagne sur la lettre « VS ».
        let t = "VS,Notes\nAhri,x\n";
        let i = importer_csv(t, "Zed", "Z", "", &["adversaire=vs"], &noms()).unwrap();
        assert_eq!(i.fiche.lignes[0].adversaire, "Ahri");
    }

    #[test]
    fn sauver_et_retrouver_un_matchup() {
        let dossier = std::env::temp_dir().join(format!("stat-traque-matchups-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dossier);
        let n = noms();
        let f1 = importer_csv(TABLEAU, "Zed", "Zedking", "", &[], &n).unwrap().fiche;
        let mut f2 = f1.clone();
        f2.auteur = "Koala".into();
        f2.lignes.truncate(1);
        let mut autre = f1.clone();
        autre.champion = "Ahri".into();
        sauver(&dossier, &f1).unwrap();
        sauver(&dossier, &f2).unwrap();
        sauver(&dossier, &autre).unwrap();
        // Ré-import du même auteur : remplace, ne double pas.
        sauver(&dossier, &f1).unwrap();
        assert_eq!(fichiers(&dossier, None).len(), 3);
        assert_eq!(fichiers(&dossier, Some("Zed")).len(), 2);

        let ahri = conseils_pour(&dossier, "Zed", "Ahri");
        let auteurs: Vec<&str> = ahri.iter().map(|c| c.auteur.as_str()).collect();
        assert_eq!(auteurs, ["Koala", "Zedking"]); // ordre des fichiers, stable
        assert!(conseils_pour(&dossier, "Zed", "MonkeyKing").iter().all(|c| c.auteur == "Zedking"));
        assert!(conseils_pour(&dossier, "Zed", "Leblanc").is_empty());
        assert!(conseils_pour(&dossier, "Syndra", "Ahri").is_empty());
        assert!(conseils_pour(&dossier.join("absent"), "Zed", "Ahri").is_empty());

        let texte = texte_conseil(&ahri[1], "Zed", "Ahri");
        assert!(texte.starts_with("Zed contre Ahri — fiche de Zedking"));
        assert!(texte.contains("Difficulté : moyen (7/10)"));
        assert!(texte.contains("\n    Attends son charme\n    Puis all-in"));
        // Texte de l'auteur déjà clair : pas répété entre parenthèses.
        let mut wu = conseils_pour(&dossier, "Zed", "MonkeyKing").remove(0);
        assert!(texte_conseil(&wu, "Zed", "Wukong").contains("Difficulté : facile (Easy)\n"));
        wu.conseil.difficulte = "Facile".into();
        assert!(texte_conseil(&wu, "Zed", "Wukong").contains("Difficulté : facile\n"));
        let _ = std::fs::remove_dir_all(&dossier);
    }

    #[test]
    fn liens_google_sheets() {
        let base = "https://docs.google.com/spreadsheets/d/1AbC-d_9";
        assert_eq!(
            lien_export_google(&format!("{base}/edit#gid=42")).as_deref(),
            Some("https://docs.google.com/spreadsheets/d/1AbC-d_9/export?format=csv&gid=42")
        );
        assert_eq!(
            lien_export_google(&format!("{base}/edit?usp=sharing")).as_deref(),
            Some("https://docs.google.com/spreadsheets/d/1AbC-d_9/export?format=csv")
        );
        assert_eq!(
            lien_export_google(&format!("{base}/edit?gid=7#gid=7")).as_deref(),
            Some("https://docs.google.com/spreadsheets/d/1AbC-d_9/export?format=csv&gid=7")
        );
        assert_eq!(
            lien_export_google("https://docs.google.com/spreadsheets/d/e/2PACX-1v_x/pubhtml?gid=3&single=true")
                .as_deref(),
            Some("https://docs.google.com/spreadsheets/d/e/2PACX-1v_x/pub?output=csv&gid=3")
        );
        let deja = format!("{base}/pub?output=csv");
        assert_eq!(lien_export_google(&deja).as_deref(), Some(deja.as_str()));
        assert_eq!(lien_export_google("https://exemple.com/fiche.csv"), None);
        assert_eq!(lien_export_google("fiche.csv"), None);
    }
}
