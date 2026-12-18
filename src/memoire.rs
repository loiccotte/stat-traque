//! Rendre la RAM au système quand l'app retombe au repos.
//!
//! Le problème : au démarrage, des threads « de fond » travaillent quelques secondes
//! (Data Dragon, vérification de la clé, tier list, mise à jour). Ils chargent les
//! bibliothèques HTTPS de Windows (schannel, crypt32...) et touchent du code et des
//! données. Ces pages restent ensuite dans l'**ensemble de travail** du processus
//! (la RAM physique qui lui est attribuée, la colonne « Mémoire » du Gestionnaire des
//! tâches et le `WorkingSet64` mesuré par `scripts/mesure.ps1`) tant que Windows
//! n'en a pas besoin ailleurs, alors que l'app n'y touche plus : ~16 Mo mesurés en CI,
//! dont seulement ~4 Mo de mémoire privée.
//!
//! La solution : quand le DERNIER travail de fond se termine, on demande à Windows de
//! retirer de l'ensemble de travail toutes les pages dont il peut se passer
//! (`SetProcessWorkingSetSize(processus, -1, -1)`, documenté par Microsoft pour ça).
//! Rien n'est perdu : une page retirée qui resservirait est relue par Windows (depuis la
//! liste d'attente en RAM, ou le disque). Au repos l'app dort, elle n'y touche donc pas :
//! la RAM reste disponible pour le jeu.
//!
//! Événementiel, pas de minuterie : l'allègement se déclenche à la fin d'un travail,
//! jamais « toutes les N secondes ».
//!
//! Utilisation : au début d'un thread de fond, `let _jeton = memoire::travail_de_fond();`.
//! Quand le jeton est lâché (fin du thread, même sur erreur ou `return` anticipé), le
//! compteur baisse ; s'il tombe à 0, on allège.

use std::sync::atomic::{AtomicUsize, Ordering};

/// Compte les travaux de fond en cours. Séparé du global pour être testé sans Windows.
pub struct Compteur(AtomicUsize);

impl Compteur {
    pub const fn new() -> Self {
        Compteur(AtomicUsize::new(0))
    }

    /// Un travail commence.
    pub fn entrer(&self) {
        // `Relaxed` suffit : on ne protège aucune autre donnée avec ce compteur.
        self.0.fetch_add(1, Ordering::Relaxed);
    }

    /// Un travail se termine. Renvoie `true` s'il était le dernier (compteur tombé à 0).
    /// `fetch_sub` renvoie la valeur AVANT la soustraction : 1 -> c'était le dernier.
    pub fn sortir(&self) -> bool {
        self.0.fetch_sub(1, Ordering::Relaxed) == 1
    }

    #[cfg(test)]
    fn valeur(&self) -> usize {
        self.0.load(Ordering::Relaxed)
    }
}

/// Le compteur de toute l'app (`static` : une seule valeur partagée par tous les threads).
static TRAVAUX: Compteur = Compteur::new();

/// Jeton d'un travail de fond. Le lâcher (fin de portée) signale la fin du travail.
/// `#[must_use]` : `memoire::travail_de_fond();` sans `let _jeton =` le lâcherait aussitôt.
#[must_use = "garder le jeton jusqu'à la fin du travail : `let _jeton = ...`"]
pub struct TravailDeFond(());

impl Drop for TravailDeFond {
    fn drop(&mut self) {
        if TRAVAUX.sortir() {
            alleger();
        }
    }
}

/// Déclare un travail de fond (voir l'explication en haut du fichier).
pub fn travail_de_fond() -> TravailDeFond {
    TRAVAUX.entrer();
    TravailDeFond(())
}

/// Retire de la RAM physique les pages dont l'app n'a pas besoin maintenant.
/// Coût : un appel système (~1 ms) ; ne fait rien hors Windows.
/// Ne pas appeler en boucle : chaque page retirée puis réutilisée coûte une relecture.
pub fn alleger() {
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Threading::{GetCurrentProcess, SetProcessWorkingSetSize};
        // SAFETY : `GetCurrentProcess` renvoie une pseudo-poignée toujours valide (rien à
        // fermer) ; (-1, -1), soit `usize::MAX` deux fois, signifie « retirer le plus de
        // pages possible » d'après la documentation de SetProcessWorkingSetSize.
        let ok = unsafe { SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX) } != 0;
        if !ok {
            crate::log!("Mémoire : allègement refusé par Windows.");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn le_dernier_travail_declenche_l_allegement() {
        let c = Compteur::new();
        c.entrer();
        c.entrer();
        assert!(!c.sortir(), "un travail reste en cours : pas encore");
        assert!(c.sortir(), "c'était le dernier : on allège");
        assert_eq!(c.valeur(), 0);
    }

    #[test]
    fn un_nouveau_travail_apres_le_repos_redeclenche() {
        let c = Compteur::new();
        c.entrer();
        assert!(c.sortir());
        // Plus tard (ex. client LoL fermé puis rouvert) : nouveau cycle.
        c.entrer();
        assert!(c.sortir());
    }

    #[test]
    fn compteur_partage_entre_threads() {
        // 8 threads entrent puis sortent : exactement UN voit le compteur tomber à 0
        // (ou plusieurs si le compteur repasse par 0 entre deux, jamais aucun).
        static C: Compteur = Compteur::new();
        let fils: Vec<_> = (0..8)
            .map(|_| {
                std::thread::spawn(|| {
                    C.entrer();
                    C.sortir()
                })
            })
            .collect();
        let derniers = fils.into_iter().map(|f| f.join().unwrap()).filter(|&d| d).count();
        assert!(derniers >= 1);
        assert_eq!(C.valeur(), 0);
    }

    #[test]
    fn jeton_global_ne_panique_pas() {
        // Hors Windows `alleger` ne fait rien ; on vérifie seulement le cycle du jeton.
        let a = travail_de_fond();
        let b = travail_de_fond();
        drop(a);
        drop(b);
        alleger();
    }
}
