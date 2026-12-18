//! F14 : winrate d'un joueur sur le champion qu'il joue, et son nombre de parties.
//!
//! D'où viennent les chiffres ?
//!  - **Moi** : ma base locale (historique, ~100 dernières parties) -> 0 requête.
//!  - **Les autres** : l'API Riot n'a AUCUN point d'accès « winrate par champion ».
//!    Il faut regarder le détail de leurs parties (match-v5, ~60 Ko chacune). On se sert :
//!      1. des ids de leurs 20 dernières parties, DÉJÀ demandés pour détecter les duos
//!         (module rangs) -> 0 requête de plus ;
//!      2. du cache permanent des parties (une partie terminée ne change jamais) : une
//!         partie déjà vue (jouée avec moi, fiche demandée...) se relit sur le disque ;
//!      3. en option seulement (`bilan_reseau=N` dans reglages.txt, 0 par défaut) :
//!         N parties manquantes téléchargées par joueur, via le limiteur et le cache.
//!
//!    Le résultat dit sur combien de parties il porte (`regardees`) : 2 parties sur
//!    Ahri parmi 4 regardées, ce n'est pas « 2 parties sur Ahri cette saison ».
//!
//! On ne compte que les parties de la même famille de modes que la partie en cours
//! (Faille, ARAM, Arena) : jouer Jinx en ARAM ne dit rien de sa Jinx en classée.
//! Les remakes sont ignorés (comme partout ailleurs dans l'app).
//!
//! RAM : une partie est lue avec une petite structure serde qui ne garde que 4 champs
//! par participant (le reste du JSON est sauté sans être stocké), puis lâchée.

use crate::historique::{famille, Famille, ResumePartie};

/// Nombre maximum de parties téléchargeables par joueur (réglage `bilan_reseau`).
/// 9 autres joueurs x 5 = 45 requêtes, qui s'ajoutent aux ~31 des rangs : ~76 sur les
/// 100 / 2 min d'une clé dev (le limiteur fait attendre au-delà, rien n'est perdu).
/// Arena (jusqu'à 15 autres joueurs) : jusqu'à 75 de plus, étalées par le limiteur.
/// Une partie téléchargée d'un autre mode (ARAM...) compte dans le budget puis est ignorée.
pub const RESEAU_MAX: u8 = 5;

/// D'où vient un bilan (pour l'afficher honnêtement).
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Source {
    /// Ma base locale (toutes mes parties connues).
    Locale,
    /// Les dernières parties du joueur qu'on a pu lire (cache, ou réseau en option).
    Recentes,
}

/// Bilan d'un joueur sur un champion.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct BilanChampion {
    /// Parties jouées sur CE champion (dans la famille de modes, remakes exclus).
    pub parties: u16,
    pub victoires: u16,
    /// Parties regardées en tout (tous champions), même famille de modes.
    pub regardees: u16,
    pub source: Source,
}

impl BilanChampion {
    /// Winrate en %, None s'il n'y a aucune partie sur le champion.
    pub fn winrate(&self) -> Option<f32> {
        (self.parties > 0).then(|| self.victoires as f32 * 100.0 / self.parties as f32)
    }

    /// Texte court pour un tableau : « 60 % (5) », ou « aucune » (aucune partie connue).
    pub fn texte_court(&self) -> String {
        match self.winrate() {
            Some(w) => format!("{:.0} % ({})", w, self.parties),
            None => "aucune".into(),
        }
    }

    /// Texte complet pour le journal ou une infobulle.
    pub fn texte_long(&self) -> String {
        let debut = match self.winrate() {
            Some(w) => format!("{:.0} % de victoires sur {} partie{}", w, self.parties, pluriel(self.parties)),
            None => "aucune partie".into(),
        };
        match self.source {
            Source::Locale => format!("{debut} sur ce champion (ta base locale)"),
            Source::Recentes if self.regardees == 1 => format!("{debut} sur ce champion (une seule de ses parties lue)"),
            Source::Recentes => format!("{debut} sur ce champion parmi ses {} dernières parties lues", self.regardees),
        }
    }
}

fn pluriel(n: u16) -> &'static str {
    if n > 1 { "s" } else { "" }
}

/// La famille de modes à comparer : celle de la partie en cours, la Faille si inconnue.
pub fn famille_de(file: Option<u16>) -> Famille {
    file.map_or(Famille::Faille, famille)
}

// ---------- Moi : base locale ----------

/// Mon bilan sur `champion` d'après ma base locale (plus récentes d'abord). 0 requête.
pub fn bilan_local(parties: &[ResumePartie], champion: u16, f: Famille) -> BilanChampion {
    let mut b = BilanChampion { parties: 0, victoires: 0, regardees: 0, source: Source::Locale };
    for p in parties.iter().filter(|p| !p.remake && p.famille() == f) {
        b.regardees = b.regardees.saturating_add(1);
        if p.champion == champion {
            b.parties = b.parties.saturating_add(1);
            b.victoires = b.victoires.saturating_add(p.victoire as u16);
        }
    }
    b
}

// ---------- Les autres : détail de leurs parties ----------

/// Ce qu'on lit d'une partie match-v5 : le strict minimum. serde saute tous les autres
/// champs sans les stocker (pas de `serde_json::Value` de 60 Ko en mémoire).
#[derive(serde::Deserialize)]
struct PartieMini {
    info: InfoMini,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct InfoMini {
    #[serde(default)]
    queue_id: u16,
    #[serde(default)]
    participants: Vec<ParticipantMini>,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct ParticipantMini {
    #[serde(default)]
    puuid: String,
    #[serde(default)]
    champion_id: u16,
    #[serde(default)]
    win: bool,
    #[serde(default)]
    game_ended_in_early_surrender: bool,
}

/// Le joueur dans une partie : (file, champion, victoire, remake). None si le JSON est
/// illisible ou si le joueur n'y est pas.
fn participation(json: &str, puuid: &str) -> Option<(u16, u16, bool, bool)> {
    let p: PartieMini = serde_json::from_str(json).ok()?;
    let moi = p.info.participants.into_iter().find(|x| x.puuid == puuid)?;
    Some((p.info.queue_id, moi.champion_id, moi.win, moi.game_ended_in_early_surrender))
}

/// Le texte est-il une partie match-v5 lisible ? (sert à repérer un cache abîmé)
fn participation_lisible(json: &str) -> bool {
    serde_json::from_str::<PartieMini>(json).is_ok()
}

/// Bilan d'un joueur sur `champion` à partir des ids de ses dernières parties.
/// `lire(id)` renvoie le JSON match-v5 d'une partie, ou None si on ne l'a pas (pas en
/// cache et plus de budget réseau). None si aucune partie de la famille n'a été lue :
/// on n'affiche rien plutôt qu'un « 0 partie » trompeur.
pub fn bilan_recent(
    ids: &[String],
    puuid: &str,
    champion: u16,
    f: Famille,
    mut lire: impl FnMut(&str) -> Option<String>,
) -> Option<BilanChampion> {
    let mut b = BilanChampion { parties: 0, victoires: 0, regardees: 0, source: Source::Recentes };
    for id in ids {
        let Some((file, champ, victoire, remake)) = lire(id).and_then(|json| participation(&json, puuid)) else {
            continue;
        };
        if remake || famille(file) != f {
            continue;
        }
        b.regardees += 1;
        if champ == champion {
            b.parties += 1;
            b.victoires += victoire as u16;
        }
    }
    (b.regardees > 0).then_some(b)
}

/// Budget réseau par joueur, lu dans les réglages (`bilan_reseau=N`, borné à RESEAU_MAX).
pub fn budget_reseau(reglages: &crate::stockage::Reglages) -> u8 {
    reglages.get("bilan_reseau").and_then(|v| v.trim().parse::<u8>().ok()).unwrap_or(0).min(RESEAU_MAX)
}

/// Bilan d'un autre joueur via l'API Riot : cache d'abord, puis au plus `budget`
/// parties téléchargées (limiteur global + cache permanent : jamais deux fois).
pub fn bilan_autre(
    api: &crate::riot_api::RiotApi,
    ids: &[String],
    puuid: &str,
    champion: u16,
    file: Option<u16>,
    budget: u8,
) -> Option<BilanChampion> {
    let mut restant = budget;
    bilan_recent(ids, puuid, champion, famille_de(file), |id| {
        if let Some(json) = api.partie_en_cache(id) {
            // Fichier abîmé (coupure pendant une ancienne écriture...) : on l'oublie et
            // on le retélécharge si le budget le permet, sinon la partie est sautée.
            if participation_lisible(&json) {
                return Some(json);
            }
            api.oublier_partie(id);
        }
        if restant == 0 {
            return None;
        }
        restant -= 1;
        // Écrit dans le cache permanent et renvoyé en texte : jamais téléchargé 2 fois.
        api.telecharger_partie(id).ok()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn resume(champion: u16, file: u16, victoire: bool, remake: bool) -> ResumePartie {
        ResumePartie {
            id: "EUW1_1".into(),
            date: 0,
            file,
            champion,
            role: None,
            victoire,
            remake,
            kills: 0,
            morts: 0,
            assists: 0,
            cs: 0,
            duree: 1800,
            degats: 0,
            vision: 0,
            or: 0,
            patch: "16.23".into(),
            lp: None,
            metriques: None,
        }
    }

    #[test]
    fn bilan_local_compte_le_champion_dans_la_famille() {
        let parties = [
            resume(103, 420, true, false),
            resume(103, 440, false, false),
            resume(103, 420, true, false),
            resume(103, 450, true, false), // ARAM : pas la même famille
            resume(103, 420, false, true), // remake : ignoré
            resume(238, 420, false, false),
        ];
        let b = bilan_local(&parties, 103, Famille::Faille);
        assert_eq!((b.parties, b.victoires, b.regardees), (3, 2, 4));
        assert_eq!(b.source, Source::Locale);
        assert_eq!(b.texte_court(), "67 % (3)");
        // En ARAM : 1 partie sur Ahri, gagnée.
        let aram = bilan_local(&parties, 103, Famille::Aram);
        assert_eq!((aram.parties, aram.victoires, aram.regardees), (1, 1, 1));
        // Champion jamais joué.
        let jamais = bilan_local(&parties, 1, Famille::Faille);
        assert_eq!(jamais.winrate(), None);
        assert_eq!(jamais.texte_court(), "aucune");
        assert!(jamais.texte_long().starts_with("aucune partie"));
    }

    /// JSON match-v5 réduit (les vrais ont des centaines de champs en plus, ignorés).
    fn partie(file: u16, joueurs: &[(&str, u16, bool)], remake: bool) -> String {
        let p: Vec<String> = joueurs
            .iter()
            .map(|(puuid, c, w)| {
                format!(
                    r#"{{"puuid":"{puuid}","championId":{c},"win":{w},"gameEndedInEarlySurrender":{remake},"kills":3,"challenges":{{"kda":2.5}}}}"#
                )
            })
            .collect();
        format!(r#"{{"metadata":{{"matchId":"x"}},"info":{{"queueId":{file},"gameDuration":1800,"participants":[{}]}}}}"#, p.join(","))
    }

    #[test]
    fn bilan_recent_lit_seulement_ce_qui_est_disponible() {
        let ids: Vec<String> = ["m1", "m2", "m3", "m4", "m5", "m6"].iter().map(|s| s.to_string()).collect();
        let lire = |id: &str| -> Option<String> {
            match id {
                "m1" => Some(partie(420, &[("p", 103, true), ("autre", 238, false)], false)),
                "m2" => Some(partie(420, &[("p", 103, false)], false)),
                "m3" => Some(partie(420, &[("p", 238, true)], false)),
                "m4" => Some(partie(450, &[("p", 103, true)], false)), // ARAM
                "m5" => Some(partie(420, &[("p", 103, true)], true)), // remake
                _ => None,                                              // pas en cache
            }
        };
        let b = bilan_recent(&ids, "p", 103, Famille::Faille, lire).unwrap();
        assert_eq!((b.parties, b.victoires, b.regardees), (2, 1, 3));
        assert_eq!(b.source, Source::Recentes);
        assert_eq!(b.texte_court(), "50 % (2)");
        assert!(b.texte_long().contains("parmi ses 3 dernières parties lues"));
    }

    #[test]
    fn rien_de_lu_donne_aucun_bilan() {
        let ids = vec!["m1".to_string(), "m2".to_string()];
        assert_eq!(bilan_recent(&ids, "p", 103, Famille::Faille, |_| None), None);
        // JSON abîmé ou joueur absent de la partie : ignoré, pas de panique.
        let lire = |id: &str| if id == "m1" { Some("{pas du json".to_string()) } else { Some(partie(420, &[("q", 1, true)], false)) };
        assert_eq!(bilan_recent(&ids, "p", 103, Famille::Faille, lire), None);
        // Que des parties d'une autre famille : rien non plus.
        let aram = |_: &str| Some(partie(450, &[("p", 103, true)], false));
        assert_eq!(bilan_recent(&ids, "p", 103, Famille::Faille, aram), None);
    }

    #[test]
    fn regardees_mais_jamais_sur_ce_champion() {
        let ids = vec!["m1".to_string()];
        let b = bilan_recent(&ids, "p", 103, Famille::Faille, |_| Some(partie(420, &[("p", 238, true)], false))).unwrap();
        assert_eq!((b.parties, b.regardees), (0, 1));
        assert_eq!(b.texte_court(), "aucune");
        assert!(b.texte_long().contains("une seule de ses parties lue"));
    }

    #[test]
    fn repere_un_cache_abime() {
        assert!(participation_lisible(&partie(420, &[("p", 1, true)], false)));
        assert!(!participation_lisible("{\"info\":{\"queueId\":4"));
        assert!(!participation_lisible("{}"));
    }

    #[test]
    fn budget_reseau_borne() {
        let r = |t: &str| crate::stockage::Reglages::depuis_texte(t);
        assert_eq!(budget_reseau(&r("")), 0);
        assert_eq!(budget_reseau(&r("bilan_reseau=3")), 3);
        assert_eq!(budget_reseau(&r("bilan_reseau=99")), RESEAU_MAX);
        assert_eq!(budget_reseau(&r("bilan_reseau=beaucoup")), 0);
    }

    #[test]
    fn famille_inconnue_donne_la_faille() {
        assert_eq!(famille_de(None), Famille::Faille);
        assert_eq!(famille_de(Some(450)), Famille::Aram);
    }
}
