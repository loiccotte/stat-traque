//! Côté de Flash (touche D ou F) : réglé à la main OU mémorisé tout seul (F03).
//!
//! Le problème : chaque joueur a SA touche Flash (D ou F) et la garde depuis des années.
//! Si stat-traque applique « Flash + Embrasement » avec Flash du mauvais côté, le
//! joueur appuie sur la mauvaise touche en partie. Il faut donc respecter son habitude.
//!
//! Comment on la connaît, sans rien lui demander :
//! en champ select, le client pré-remplit les sorts avec ceux de la partie précédente
//! (le choix du joueur), et chaque changement fait par le joueur arrive par le
//! WebSocket (session de champ select, champs `spell1Id` = touche D, `spell2Id` = F).
//! Dès qu'on voit Flash dans ses sorts, on note le côté dans `reglages.txt`.
//!
//! Réglage `flash` dans `reglages.txt` :
//!   - absent ou `auto` : côté appris tout seul (clé `flash_memorise`), D tant que rien n'est appris ;
//!   - `d` ou `f`       : choisi à la main dans l'onglet Réglages, jamais modifié par l'app.
//!
//! Tout ce module est fait de fonctions PURES (aucun accès disque ni réseau) :
//! elles se testent sans client LoL. Coût : quelques comparaisons par mise à jour
//! du champ select, une écriture de fichier seulement quand le côté change (rare).

use crate::stockage::Reglages;

/// Identifiant Data Dragon du sort Flash (« SummonerFlash », clé 4).
pub const FLASH: u16 = 4;

/// Clé de `reglages.txt` où l'app range le côté appris (séparée de `flash`, que seul
/// le joueur modifie : la fenêtre et le cerveau ne se marchent jamais dessus).
pub const CLE_MEMORISE: &str = "flash_memorise";

/// Les deux touches de sorts d'invocateur.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Touche {
    D,
    F,
}

impl Touche {
    /// Texte rangé dans `reglages.txt` ("d" ou "f").
    pub fn texte(self) -> &'static str {
        match self {
            Touche::D => "d",
            Touche::F => "f",
        }
    }

    /// Lecture tolérante : "d", "D", " f " ... Tout le reste = `None`.
    pub fn lire(texte: &str) -> Option<Touche> {
        match texte.trim() {
            t if t.eq_ignore_ascii_case("d") => Some(Touche::D),
            t if t.eq_ignore_ascii_case("f") => Some(Touche::F),
            _ => None,
        }
    }
}

/// Ce que le joueur a choisi dans l'onglet Réglages.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Choix {
    /// L'app suit l'habitude observée en champ select.
    Auto,
    /// Côté imposé à la main : l'app ne l'apprend ni ne le change.
    Fixe(Touche),
}

/// Réglage `flash` : `d` / `f` = fixe, tout le reste (absent, `auto`, faute de frappe) = auto.
pub fn choix(r: &Reglages) -> Choix {
    match r.get("flash").and_then(Touche::lire) {
        Some(t) => Choix::Fixe(t),
        None => Choix::Auto,
    }
}

/// Côté appris (clé `flash_memorise`), s'il y en a un.
pub fn memorise(r: &Reglages) -> Option<Touche> {
    r.get(CLE_MEMORISE).and_then(Touche::lire)
}

/// La touche où placer Flash : le choix fixe, sinon le côté appris, sinon D
/// (la touche par défaut du client pour Flash).
pub fn touche_a_utiliser(r: &Reglages) -> Touche {
    match choix(r) {
        Choix::Fixe(t) => t,
        Choix::Auto => memorise(r).unwrap_or(Touche::D),
    }
}

/// Où est Flash dans ces sorts (`spell1Id` = D, `spell2Id` = F) ? `None` sans Flash.
pub fn touche_de_flash(sorts: (u16, u16)) -> Option<Touche> {
    match sorts {
        (FLASH, _) => Some(Touche::D),
        (_, FLASH) => Some(Touche::F),
        _ => None,
    }
}

/// Faut-il écrire un nouveau côté dans `reglages.txt` ? Renvoie la touche à mémoriser.
///
/// Oui seulement si : le réglage est en auto, les sorts observés contiennent Flash,
/// et ce côté est différent de celui déjà mémorisé (pas d'écriture inutile).
/// Remarque : après que l'app a elle-même appliqué des sorts, Flash est du côté
/// mémorisé, donc rien n'est réécrit ; seul un changement du JOUEUR compte.
pub fn a_memoriser(r: &Reglages, sorts_observes: (u16, u16)) -> Option<Touche> {
    if choix(r) != Choix::Auto {
        return None;
    }
    let observee = touche_de_flash(sorts_observes)?;
    (memorise(r) != Some(observee)).then_some(observee)
}

/// Sorts à examiner dans une mise à jour du champ select, ou `None` s'il n'y a rien
/// à apprendre : pas de sorts, pas de changement depuis la mise à jour précédente
/// (`avant`), ou ce sont exactement ceux que l'APP vient d'envoyer (`appliques`) :
/// ce ne serait pas l'habitude du joueur mais notre propre choix.
pub fn sorts_du_joueur(
    maintenant: Option<(u16, u16)>,
    avant: Option<(u16, u16)>,
    appliques: Option<(u16, u16)>,
) -> Option<(u16, u16)> {
    maintenant.filter(|s| Some(*s) != avant && Some(*s) != appliques)
}

/// Range deux sorts conseillés (ordre quelconque) dans l'ordre (D, F) avec Flash
/// sur la touche voulue. Sans Flash, l'ordre conseillé est gardé tel quel.
pub fn placer(sorts: (u16, u16), touche: Touche) -> (u16, u16) {
    let (d, f) = sorts;
    match (touche_de_flash(sorts), touche) {
        // Flash est sur l'autre touche que celle voulue : on échange.
        (Some(Touche::D), Touche::F) | (Some(Touche::F), Touche::D) => (f, d),
        _ => (d, f),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const EMBRASEMENT: u16 = 14;
    const TP: u16 = 12;

    fn r(texte: &str) -> Reglages {
        Reglages::depuis_texte(texte)
    }

    #[test]
    fn lecture_du_reglage() {
        assert_eq!(choix(&r("")), Choix::Auto, "absent = auto");
        assert_eq!(choix(&r("flash=auto")), Choix::Auto);
        assert_eq!(choix(&r("flash=n'importe quoi")), Choix::Auto);
        assert_eq!(choix(&r("flash=d")), Choix::Fixe(Touche::D));
        assert_eq!(choix(&r("flash= F ")), Choix::Fixe(Touche::F), "majuscules et espaces tolérés");
    }

    #[test]
    fn touche_choisie_puis_memorisee_puis_d() {
        assert_eq!(touche_a_utiliser(&r("")), Touche::D, "rien d'appris : D");
        assert_eq!(touche_a_utiliser(&r("flash_memorise=f")), Touche::F);
        assert_eq!(touche_a_utiliser(&r("flash=auto\nflash_memorise=f")), Touche::F);
        // Le choix à la main passe toujours avant ce qui a été appris.
        assert_eq!(touche_a_utiliser(&r("flash=d\nflash_memorise=f")), Touche::D);
        assert_eq!(touche_a_utiliser(&r("flash_memorise=xyz")), Touche::D, "valeur abîmée ignorée");
    }

    #[test]
    fn ou_est_flash() {
        assert_eq!(touche_de_flash((FLASH, EMBRASEMENT)), Some(Touche::D));
        assert_eq!(touche_de_flash((TP, FLASH)), Some(Touche::F));
        assert_eq!(touche_de_flash((TP, EMBRASEMENT)), None);
        // Arena / mode sans sorts : le client envoie 0.
        assert_eq!(touche_de_flash((0, 0)), None);
    }

    #[test]
    fn apprend_seulement_en_auto_et_seulement_si_ca_change() {
        // Premier champ select : le client pré-remplit Flash sur F -> on l'apprend.
        assert_eq!(a_memoriser(&r(""), (EMBRASEMENT, FLASH)), Some(Touche::F));
        // Déjà mémorisé : aucune écriture.
        assert_eq!(a_memoriser(&r("flash_memorise=f"), (EMBRASEMENT, FLASH)), None);
        // Le joueur repasse Flash sur D : on suit.
        assert_eq!(a_memoriser(&r("flash_memorise=f"), (FLASH, TP)), Some(Touche::D));
        // Pas de Flash cette partie : on ne touche à rien.
        assert_eq!(a_memoriser(&r("flash_memorise=f"), (TP, EMBRASEMENT)), None);
        // Réglage fixé à la main : jamais d'apprentissage.
        assert_eq!(a_memoriser(&r("flash=d"), (EMBRASEMENT, FLASH)), None);
    }

    #[test]
    fn ignore_les_sorts_envoyes_par_l_app() {
        let pre_rempli = Some((EMBRASEMENT, FLASH));
        // Début du champ select : sorts pré-remplis par le client = habitude du joueur.
        assert_eq!(sorts_du_joueur(pre_rempli, None, None), pre_rempli);
        // Même sorts qu'à la mise à jour précédente : rien de neuf.
        assert_eq!(sorts_du_joueur(pre_rempli, pre_rempli, None), None);
        // L'app a envoyé (Flash, TP) ; le client nous les renvoie : pas un choix du joueur.
        let nos_sorts = Some((FLASH, TP));
        assert_eq!(sorts_du_joueur(nos_sorts, pre_rempli, nos_sorts), None);
        // Puis le joueur passe Flash sur F lui-même : ça, on l'apprend.
        assert_eq!(sorts_du_joueur(Some((TP, FLASH)), nos_sorts, nos_sorts), Some((TP, FLASH)));
        assert_eq!(sorts_du_joueur(None, pre_rempli, None), None);
    }

    #[test]
    fn place_flash_du_bon_cote() {
        // Les stats rangent les paires petit id d'abord : (Flash=4, Embrasement=14).
        assert_eq!(placer((FLASH, EMBRASEMENT), Touche::D), (FLASH, EMBRASEMENT));
        assert_eq!(placer((FLASH, EMBRASEMENT), Touche::F), (EMBRASEMENT, FLASH));
        assert_eq!(placer((EMBRASEMENT, FLASH), Touche::D), (FLASH, EMBRASEMENT));
        assert_eq!(placer((EMBRASEMENT, FLASH), Touche::F), (EMBRASEMENT, FLASH));
        // Sans Flash : ordre conseillé gardé.
        assert_eq!(placer((TP, EMBRASEMENT), Touche::F), (TP, EMBRASEMENT));
    }

    #[test]
    fn apres_application_par_l_app_rien_n_est_reecrit() {
        // Boucle complète : on applique avec le côté mémorisé, le client renvoie la
        // session avec NOS sorts ; ça ne doit pas déclencher d'écriture.
        let reglages = r("flash_memorise=f");
        let appliques = placer((FLASH, EMBRASEMENT), touche_a_utiliser(&reglages));
        assert_eq!(a_memoriser(&reglages, appliques), None);
    }
}
