# ADR-001 — EpicPhoton
## GPU-Accelerated Astrophotography Studio

**Statut :** proposé pour implémentation • **Date :** 28 novembre 2026  
**Produit :** EpicPhoton • **CLI :** `epicphoton` • **Signature :** Every photon matters.  
**Public :** développeurs et agents de développement • **Langue UI initiale :** anglais, français via i18n.

## 1. Contexte et décision
EpicPhoton est un atelier natif de traitement astrophotographique, open source, local et GPU-first. Il transforme des séquences photographiques en images scientifiques et artistiques en conservant les originaux. Le produit vise d'abord le ciel profond (OSC et monochrome), puis la Voie lactée, les mosaïques et le planétaire. L'application doit être utilisable par un débutant et offrir un contrôle scientifique aux experts.

Décisions imposées : Rust, CUDA NVIDIA, interface native [Rune](https://github.com/anomalyco/rune), aucune limite artificielle du nombre de photos, estimation et mesure visibles de VRAM/RAM/disque, design professionnel très moderne, identité EpicPhoton. Aucun Electron, Tauri, WebView ou serveur obligatoire. Aucune dépendance au cloud. Le moteur ne doit pas envelopper Siril ou PixInsight.

Décisions proposées : Windows x64 prioritaire, Linux x64 ensuite ; licence MIT ou Apache-2.0 à confirmer après audit ; fichiers scientifiques FITS et TIFF ; SQLite pour les métadonnées ; cache disque régénérable ; mode CPU de référence et de secours explicite. macOS sans CUDA et autres GPU ne sont pas des cibles initiales. Aucun nom de marque ou disponibilité de dépôt n'a été vérifié.

## 2. Critères de succès et non-objectifs
- Importer un dossier de 100 000 entrées sans plafond codé en dur ni chargement de toutes les images en mémoire ; démontrer la scalabilité des métadonnées et la virtualisation.
- Empiler une séquence dont le volume décodé excède RAM et VRAM ; garantir le respect des budgets et la fidélité des résultats.
- Montrer avant lancement le pic estimé de mémoire GPU attribuable au job, le budget, l'occupation GPU globale actuelle, la RAM et le disque nécessaires ; afficher les valeurs mesurées pendant le job.
- Conserver les données linéaires, les métadonnées, les masques de validité et la provenance ; aucune modification des fichiers originaux.
- UI réactive pendant les calculs, prévisualisation progressive, navigation clavier et souris, écran ultrawide et HiDPI.
- Pas de promesse de facteur d'accélération avant mesures ; pas de génération de détails astronomiques par IA en mode scientifique.
- Pas de pilotage de monture/caméra, de réseau social, de cloud ni d'édition vidéo dans le MVP.

## 3. Stack et dépendances
| Domaine | Choix | Conditions |
|---|---|---|
| UI | Rune + rune-kit, révision Git épinglée | Vérifier API, licence et build Windows ; adapter derrière photon-ui |
| Rendu | wgpu via Rune | Pas de partage CUDA/wgpu supposé disponible |
| Calcul | Rust + cudarc + kernels CUDA C++/PTX | Épingler versions après matrice pilote/toolkit ; cuFFT selon besoins |
| CPU | Rayon, références f64 lorsque pertinent | Parallélisme borné, pas de surabonnement |
| Orchestration | Tokio et workers dédiés | Calcul CUDA hors thread UI et hors exécuteur async général |
| RAW | Rawler ou LibRaw | Spike formats, CFA, niveaux noirs, licence et packaging |
| FITS | bibliothèque Rust ou CFITSIO | Spike headers, HDU, BSCALE/BZERO, WCS, licence |
| Projet | SQLite, migrations, transactions | Cache externe, pas de BLOB géants dans la DB |
| Monitoring | NVML, CUDA Driver, API OS | Valeurs indisponibles explicitement marquées |
| Logs/tests | tracing, Criterion, tests Rust, Compute Sanitizer | Aucune télémétrie distante par défaut |

Rune est bien le projet anomalyco/rune, pas le langage Rune. Les API exactes ne sont pas figées dans cet ADR : le premier spike doit compiler une fenêtre, des textures, une liste virtualisée, un panneau de métriques et valider l'accessibilité disponible. Aucune substitution silencieuse de framework.

## 4. Architecture et frontières
```text
Rune desktop ── commands/events ── Application services
                                     │
CLI ─────────────────────────────────┤
                                     ▼
                            Pipeline planner / scheduler
                            Resource manager / telemetry
                                     │
                ┌────────────────────┴────────────────────┐
                ▼                                         ▼
          CUDA backend                              CPU reference
                └────────────────────┬────────────────────┘
                                     ▼
                         Image store / tile cache / SQLite
```
Le domaine ne dépend ni de Rune ni de CUDA. L'UI appelle des services typés ; les jobs émettent des événements, jamais des appels directs vers des widgets. Les opérations sont décrites par un DAG versionné, avec paramètres immuables par exécution. Le planificateur calcule dépendances, ressources, invalidation et ordre de calcul. La CLI utilise les mêmes services, formats et algorithmes. Un worker dédié par GPU possède son contexte CUDA ; RAII pour allocations, streams, événements et plans FFT. Les sections unsafe sont confinées et documentées. Le stockage utilise des écritures temporaires puis renommage atomique lorsque le système le permet.

```text
EpicPhoton/
  apps/desktop/             # Rune, navigation, composition
  apps/cli/                 # commandes sans UI
  crates/photon-core/       # modèles, unités, erreurs, traits
  crates/photon-app/        # services, commandes, événements
  crates/photon-io/         # RAW, FITS, TIFF, métadonnées
  crates/photon-cpu/        # référence et fallback
  crates/photon-cuda/       # driver, kernels, streams, allocateurs
  crates/photon-calibration/
  crates/photon-registration/
  crates/photon-stacking/
  crates/photon-processing/
  crates/photon-resources/  # budgets, estimations, allocator accounting
  crates/photon-storage/    # projets, cache, tuiles, checkpoints
  crates/photon-scheduler/  # DAG, jobs, reprise
  crates/photon-telemetry/  # NVML et OS
  crates/photon-ui/         # adapter Rune, composants
  crates/photon-viewport/   # zoom, textures, LOD, overlays
  crates/photon-design-system/
  kernels/{calibration,detection,registration,stacking,filters}/
  assets/  datasets/  benchmarks/  tests/
  docs/{adr,architecture,algorithms,design-system}/
  AGENTS.md  Cargo.toml  Cargo.lock
```
Les traits backend doivent exposer capacités, estimation de ressources, planification et exécution annulable. Ne pas forcer tous les opérateurs à partager une représentation mémoire unique : CPU et GPU ont des handles distincts, échanges explicites et formats documentés.

## 5. Modèle image et exactitude
FrameId stable, dimensions u64 vérifiées, strides et offsets calculés avec checked arithmetic, nombre de canaux, CFA, type de pixel, ordre des axes, unité ADU/électrons/normalisé, masque de validité, métadonnées capteur, WCS si disponible. Pixels linéaires FP32 pour travail ; accumulation FP64 ou compensation selon erreur mesurée ; FP16 limité à la prévisualisation si validé. Ne jamais confondre pixel noir et pixel manquant. NaN/Inf et saturation sont comptabilisés explicitement. Les transformations d'affichage (stretch, gamma, LUT) ne modifient pas le signal scientifique. Les opérations qui modifient la géométrie mettent à jour ou invalident le WCS. La sortie contient paramètres, version de moteur, sources, poids, cartes de rejet et couverture lorsque disponibles.

## 6. Pipeline scientifique
| Étape | MVP / implémentation | Validation |
|---|---|---|
| Import | Scan incrémental, FITS puis RAW, TIFF ; groupes par capteur, binning, filtre, exposition, température, gain | Fichiers tronqués, endian, CFA, métadonnées manquantes |
| Masters | Bias, dark, flat ; moyenne ou médiane ; correction dark-flat/bias selon workflow | Fixtures synthétiques, pixels invalides, flat nul |
| Calibration | Soustraction additive, division flat normalisé, masques, correction cosmétique optionnelle | Référence CPU, conservation du signal négatif |
| Dématriçage | Après calibration CFA ; bilinéaire puis algorithme amélioré | Motifs Bayer, artefacts aux bords |
| Analyse | Fond local robuste, détection de sources, centroïdes, FWHM, ellipticité, SNR, saturation | Étoiles injectées, faux positifs, métriques par frame |
| Alignement | Référence choisie ou auto, appariement d'étoiles, RANSAC, translation/similarité/affine ; reprojection GPU avec masque | Transformations connues, erreurs résiduelles, échecs visibles |
| Normalisation | Fond et échelle photométrique robustes sur zone valide commune, poids explicites | Différences de fond et exposition simulées |
| Empilement | Moyenne pondérée, médiane exacte, sigma clipping itératif global ; cartes de couverture/rejet | Référence CPU, invariance du découpage, valeurs aberrantes |
| Développement | Stretch auto et manuel, niveaux, courbes, balance, gradient, débruitage, recadrage ; non destructif | Histogrammes, pas de clipping silencieux |
| Export | FITS linéaire, TIFF 16/32 bits, PNG/JPEG affichage ; manifest provenance | Round-trip, profils couleur, WCS, atomicité |

Calibration : utiliser une formule adaptée au type de master. Un dark déjà corrigé du bias est distinct d'un dark brut ; ne jamais soustraire le bias deux fois. Scaling du dark désactivé par défaut si non validé, notamment en présence d'amp glow. Flat normalisé par canal/CFA et pixels invalides masqués. Les groupes incompatibles sont signalés et ne sont pas mélangés silencieusement. Permettre l'absence de masters avec avertissement et provenance.

Le modèle FITS livré (dark brut, masters par groupes, normalisation par canal) est spécifié dans [ADR-005](ADR-005-calibration.md) ; la normalisation par site CFA est reportée avec le traitement RAW/CFA.

Alignement : éviter les interpolations répétées ; composer les transformations. Prévoir des modes intersection, référence et union avec carte de couverture. Les frames non alignables restent consultables et exclues avec motif. Le choix automatique de référence tient compte de qualité et couverture.

Stacking : moyenne pondérée par sommes et poids cumulés, statistiques stables en ligne ; sigma clipping nécessite des passes globales par pixel, masque et convergence documentée ; médiane exacte nécessite sélection sur toutes les valeurs valides du pixel, potentiellement via stockage externe. Ne jamais faire une moyenne de médianes de lots ni un clipping indépendant par lot. Drizzle (phase ultérieure) demande dither et couverture appropriés, paramètres pixfrac/scale, carte de poids ; ne pas promettre un gain de résolution universel. Les modes approximatifs éventuels sont nommés explicitement et jamais activés sans choix utilisateur.

## 7. Resource Manager — exigence centrale
### 7.1 Principe
Aucune limite arbitraire de N photos ni de taille d'image. Les limites physiques (fichiers, adressage, mémoire minimale de travail, espace disque, contraintes CUDA et formats) restent explicites. Une séquence de N images ne doit pas produire N allocations GPU simultanées. Les métadonnées sont paginées, les pixels décodés à la demande. Le moteur planifie par lots ET par tuiles avec halos pour interpolations/filtres. Les données intermédiaires peuvent être stockées sur SSD. Les opérateurs globaux nécessitent une stratégie mathématique adaptée ; si aucun plan exact ne tient, proposer davantage de disque ou arrêter proprement, jamais baisser la qualité en secret.

### 7.2 Estimation avant lancement
Le préflight inspecte dimensions, canaux, formats, nombre de frames sélectionnées, algorithme, passes, masques, scratch, plans FFT, cache, taille de tuile et stratégie. Calculer bytes décodés = somme(width × height × channels × bytes_per_sample). Ce total est distinct du pic VRAM. Estimer simultanément buffers vivants, doubles buffers, scratch CUDA, mémoire de contexte et marges. Calculer besoins disque selon les intermédiaires matérialisés, checkpoints et sortie. Exposer fourchette basse/haute, hypothèses, confiance, source des chiffres. Réévaluer au lancement et à chaque changement significatif.

Budget de calcul = min(plafond utilisateur, VRAM actuellement libre moins réserve dynamique UI/OS/autres processus et marge de sécurité), borné à zéro. L'occupation déjà attribuée au job doit être réconciliée avec la mesure globale pour ne pas la compter deux fois lors d'une réévaluation. Même logique RAM et disque. Budget GPU par défaut proposé : jusqu'à 80 % de la capacité totale, sans dépasser la mémoire effectivement libre après réserve ; valeur ajustable. La réserve UI dépend des textures et de la taille de fenêtre ; ne jamais garantir un pourcentage fixe sur tous les pilotes.

### 7.3 Exemple de préflight (simulation, pas benchmark)
1 000 photos 24 MP RGB FP32 = 288 Go décodés (unités décimales). Sur un GPU 24 Go, plafond utilisateur 80 % = 19,2 Go avant réserve et occupation concurrente. Le planificateur pourrait retenir 16 Go de budget effectif et un pic prévu de 12–15 Go si les buffers calculés le permettent. Les valeurs 16 et 12–15 sont purement illustratives : aucune mesure n'a été effectuée. Afficher aussi espace disque temporaire calculé, nombre de tuiles, taille de lot, passes et éventuelles contraintes. La vitesse n'est estimée qu'après calibration locale ou mesures précédentes comparables.

### 7.4 Exécution et récupération
- Allocateur instrumenté : octets réservés, utilisés, pic, pending async frees, pool réutilisable ; allocations GPU via réservations atomiques internes, libérations RAII.
- Planifier RAM, VRAM et disque avant chaque étape ; files bornées, backpressure, pinned memory limitée ; streams CUDA et événements synchronisés selon dépendances.
- Décoder en arrière-plan, précharger de façon bornée ; éviter les copies et synchronisations inutiles ; stocker les données calibrées si économiquement pertinent.
- Sur pression mémoire ou CUDA OOM récupérable : libérer caches sûrs, réduire lot/tuile, replanifier au dernier checkpoint valide ; aucune boucle infinie de retry. Si contexte perdu, recréer le worker ou demander redémarrage selon état du pilote.
- Sur manque de disque, suspendre avant écriture risquée ; permettre choix d'un autre volume et reprise. Ne supprimer que les fichiers temporaires gérés, jamais les originaux.
- Annulation coopérative à la frontière des unités de travail ; ne pas libérer un buffer encore utilisé par un kernel. Pause effective après point sûr. Checkpoints atomiques avec hashes, paramètres, version moteur, état des passes et tuiles.
- GPU UI séparé logiquement du calcul. Fallback CPU autorisé explicitement, affichage du changement de backend et estimation révisée. Pas de fallback silencieux.

### 7.5 Télémétrie
Mesures internes exactes pour allocations suivies, NVML pour métriques carte, CUDA pour mémoire libre, OS pour RAM/SSD. Ne pas confondre VRAM globale, VRAM processus (parfois indisponible sur Windows WDDM), mémoire réservée par pool et octets actifs du job. Température, puissance, utilisation GPU, débit I/O, débit par phase, pics et ETA avec lissage. Cadence proposée 2–5 Hz, UI coalescée ; pas d'attente GPU juste pour afficher un graphique. Un champ indisponible affiche « — ». ETA inconnu avant échantillons suffisants.

## 8. Stockage et modèle relationnel
Projet local portable : fichier `project.sqlite` et dossier `artifacts/` pour résultats durables ; `cache/` configurable sur autre volume ; manifest versionné. Originaux référencés par chemins relatifs si possible et empreintes vérifiables. Relocalisation assistée. Pas de copie automatique des originaux sans consentement. SQLite WAL lorsque compatible avec le volume local ; transactions courtes et single writer ; accès réseau non supporté initialement.

| Table | Colonnes principales |
|---|---|
| projects | id, name, schema_version, created_at, updated_at, settings_json |
| sessions | id, project_id, label, captured_at, target, instrument_json |
| frames | id, session_id, uri, fingerprint, type, status, width, height, channels, cfa, exposure_us, gain, temperature, filter, metadata_json |
| frame_metrics | frame_id, algorithm_version, star_count, fwhm, eccentricity, snr, background, saturation, score |
| frame_groups | id, project_id, type, compatibility_key, settings_json |
| group_frames | group_id, frame_id, included, manual_weight |
| registrations | frame_id, reference_id, run_id, transform_json, residual, inlier_count, status |
| pipeline_nodes | id, project_id, kind, algorithm_version, params_json |
| pipeline_edges | src_node_id, src_port, dst_node_id, dst_port |
| jobs | id, project_id, state, plan_json, params_hash, backend, created_at, error_json |
| job_steps | id, job_id, node_id, state, completed_units, total_units |
| checkpoints | id, job_step_id, manifest_uri, checksum, created_at |
| artifacts | id, project_id, job_id, kind, uri, checksum, size_bytes, metadata_json |
| edits | id, artifact_id, parent_id, operation, params_json, created_at |
| exports | id, artifact_id, uri, format, settings_json, created_at |

FK et index sur project_id/session_id, état, type et ordre stable ; pagination keyset pour grosses listes. IDs stables ; contraintes d'unicité sur relations et caches ; migration testée avec sauvegarde. Les empreintes de cache incluent sources, ordre pertinent, paramètres, versions, géométrie, précision et backend si nécessaire. Modifier un nœud invalide seulement ses descendants. Les métriques haute fréquence restent en mémoire ou journal borné, pas en lignes SQLite à chaque rafraîchissement.

## 9. Contrats applicatifs et états
Commandes : CreateProject, OpenProject, ImportPaths, CancelImport, ClassifyFrames, UpdateSelection, SetReferenceFrame, AnalyzeFrames, UpdateNode, EstimateJob, StartJob, PauseJob, ResumeJob, CancelJob, RetryJob, RelocateSources, ExportArtifact, SetResourceBudget, ClearCache. Les commandes retournent résultat typé ou erreur actionnable ; pas de blocage UI. Événements : ImportProgress, FrameUpdated, PlanReady, JobStateChanged, StepProgress, ResourceSnapshot, PreviewReady, CheckpointSaved, WarningRaised, JobFailed, ArtifactCreated. IDs de job et séquence monotone pour ignorer événements périmés. Coalescer progression et métriques ; conserver événements terminaux.

États : draft → estimating → ready → queued → running → completed. Branches running → pausing → paused → queued ; running/paused → cancelling → cancelled ; running → recoverable_failure → queued ou failed. À la réouverture, job interrompu devient recoverable si checkpoint et sources compatibles. États de frame : discovered, indexed, analyzed, excluded, failed, missing. Les états de traitement sont par job, pas écrasés globalement sur frame.

## 10. UX et écrans Rune
Layout desktop : barre de titre native personnalisée uniquement si Rune le permet sans dégrader accessibilité ; barre de navigation compacte en haut ; panneau gauche 240–320 dp, viewport central extensible, inspecteur droit 300–360 dp, filmstrip bas 100–140 dp, status bar 30 dp. Panneaux redimensionnables, rabattables, mémorisés par workspace. À largeur réduite, inspecteur en overlay non bloquant. Aucun layout figé à une résolution.

| Écran | Contenu et interactions |
|---|---|
| Welcome | Projets récents, nouveau projet, ouvrir, importer dossier, état CUDA et aide ; pas de dashboard marketing |
| Library | Arborescence sessions/groupes, table virtualisée avec thumbnails optionnels, filtres, tri, multi-sélection, drag/drop, classification manuelle, détails EXIF/FITS, relocalisation |
| Analyze | Tableau FWHM/SNR/ellipticité/fond/étoiles, histogrammes, nuage de points, seuils et sélection synchronisée, overlay centroïdes, motif de rejet, référence |
| Calibrate | Groupes masters, associations compatibles, aperçu dark/flat, paramètres, avertissements, comparaison calibré/brut, lancement par groupe |
| Align | Référence, overlay appariements, résidus, modèle géométrique, aperçu clignotant/avant-après, couverture, réessai frames échouées |
| Stack | Algorithme, poids, rejet, normalisation, géométrie, aperçu carte de couverture, estimation ressources persistante, CTA Run stack ; mode guidé et avancé |
| Develop | Viewport dominant, histogramme RGB/mono, courbes, black/white point, stretch, balance, gradient, crop, historique et undo/redo ; toggles linéaire/affichage |
| Pipeline | DAG éditable ultérieurement, ports typés, dépendances, statuts, invalidation, presets ; vue séquentielle MVP |
| Export | Sélection artifact, format, bit depth, linéaire ou rendu, profil, destination, taille estimée, provenance, prévention overwrite |
| Performance | GPU sélectionné, courbes temporelles, occupation globale vs job, VRAM/RAM/disque, température, débit, ETA, job queue, budgets, détails de plan |
| Settings | Langue, thème, cache, budgets, backend, raccourcis, diagnostics, licences, version et logs |

### 10.1 Parcours principal
Créer projet → déposer dossiers → scan avec progression → classification proposée et validation → analyse → sélection/référence → calibration et alignement → choix stack → preflight → exécution avec pause/annulation → résultat linéaire → développement → export. Les erreurs ne renvoient jamais au début du parcours. Mode débutant propose presets expliqués ; mode expert révèle tous paramètres sans modifier silencieusement les choix.

### 10.2 Resource Inspector permanent
Dans la status bar : nom GPU, VRAM globale, RAM, état job, progression. Clic ouvre inspecteur. Sur Stack, afficher AVANT run : « Estimated job peak », « Available now », « Budget », « Temporary disk », stratégie, tuile/lot, avertissements. Après run : pic réel, durée et comparaison estimation/mesure. Les ressources déjà utilisées par d'autres apps ne sont pas attribuées à EpicPhoton. Si plan non viable, CTA désactivé avec résolution explicite (changer cache, réduire budget si possible, fermer autre app, CPU). Aucun seuil sur nombre de photos. Graphiques accessibles avec valeurs textuelles.

### 10.3 Viewport
Pan par espace+drag/milieu, zoom centré curseur, fit/100 %, loupe, coordonnées et valeurs pixel linéaires, histogramme ROI, overlays étoiles/masques, comparaison split ou blink, fond neutre. Pyramid/tiled textures, LRU sous budget, previews downsampled signalées, résolution native disponible. Premier chemin CUDA→RAM pinned bornée→texture wgpu ; interop sans copie seulement après spike sur plateformes cibles, synchronisation et lifetime prouvées. Le calcul final n'utilise jamais les pixels du preview. Si GPU saturé, prioriser réactivité et réduire la cadence de preview, pas la qualité scientifique.

## 11. Design system — Obsidian & Photon
Direction : atelier photo scientifique contemporain, dense mais lisible, sans esthétique dashboard IA, sans gradients décoratifs, néons, cartes partout ou glassmorphism. Grande photo centrale, chrome discret, lignes fines et accent fonctionnel. Identité EpicPhoton, logo abstrait photon/optique à concevoir en vectoriel ; slogan Every photon matters.

| Token | Dark | Light proposé |
|---|---|---|
| canvas | #101318 | #F2F4F7 |
| panel | #1C222B | #FFFFFF |
| panel-raised | #252D38 | #E9EDF2 |
| border | #303A48 | #CDD4DE |
| text-primary | #E0E6EF | #18212C |
| text-secondary | #A6B2C1 | #4B596A |
| accent | #A1DCE4 | #086B78 |
| spectral | #9689DC | #6249B0 |
| success | #82CA9D | #176D43 |
| warning | #E8B879 | #88510C |
| danger | #EF9393 | #A12631 |
| viewport | #090B10 | #14171D |

Typo : Inter UI (12–14 dp, labels 11–12, titres 16–22), JetBrains Mono pour métriques et données, chiffres tabulaires. Fonts et redistribution à vérifier ; fallback système. Échelle espace 4/8/12/16/24/32 ; rayons 4/6/8 ; bordures 1 dp ; ombres uniquement menus/overlays. Icônes vectorielles outline cohérentes 16/20 dp. Cibles souris compactes mais zones de clic suffisantes ; mode confort 32–40 dp. Contraste cible WCAG AA vérifié, focus visible, pas de statut par couleur seule. Animations 100–180 ms, ressorts discrets Rune, reduced motion. Graphiques scientifiques : unités, axes, légendes, couleurs RGB cohérentes et alternatives pour daltonisme.

Composants : Button (primary/secondary/ghost/danger), IconButton, Tooltip, Menu, CommandPalette, SplitPane, InspectorSection, NumericField avec unité et validation, Slider précis avec saisie numérique, VirtualTable, Filmstrip, Histogram, CurveEditor, ImageViewport, CompareSlider, StarOverlay, ResourceGauge, MetricSparkline, ProgressBar, JobRow, StatusBar, Toast, ErrorBanner, Dialog, EmptyState, Skeleton, FilePicker. Chaque composant a états idle/hover/focus/active/disabled/error/loading pertinents ; pas de fausse fonctionnalité. Catalogue Rune et captures de référence à créer dès phase 0.

Raccourcis proposés : Ctrl+K palette, Ctrl+O ouvrir, Ctrl+I importer, Ctrl+S enregistrer état, Ctrl+Z/Y historique, F fit, 1 zoom 100 %, espace pan, Tab panneaux (hors saisie). Respecter raccourcis OS et focus ; personnalisation ultérieure. Aucun raccourci destructif sans protection appropriée.

## 12. Sécurité, intégrité, observabilité
Entrées RAW/FITS potentiellement malformées : vérifier dimensions, offsets, tailles, compression, HDU, multiplication, limites du format et espace réel avant allocation ; pas de plafond arbitraire de photos. Parser isolable, pas d'exécution de scripts intégrés. Empêcher path traversal dans projets importés, suivre symlinks seulement avec politique claire, éviter boucles. Ne pas lancer shell avec paramètres utilisateur. Logs locaux structurés, rotation et export opt-in avec redaction chemins/identifiants. Suppression de cache limitée à racine gérée et manifest. Pas de télémétrie réseau, mises à jour signées si ajoutées. Vérifier licences des modèles IA, bibliothèques et redistribution CUDA.

## 13. Tests et benchmarks
- Unitaires : calibration, poids, masques, stats, transformations, arithmétique vérifiée, sérialisation, budgets.
- Propriétés : moyenne invariante à partition/ordre dans tolérance, valeurs constantes, absence de rejet sur données constantes, NaN, absence de couverture, lots 1/N, bords de tuiles et halos.
- CPU/GPU : fixtures synthétiques avec vérité terrain, FP64 de référence, tolérances absolues/relatives par algorithme documentées avant optimisation ; comparaison cartes de rejet et astrométrie. Ne pas exiger identité bit à bit entre GPU et CPU si ordre des réductions diffère.
- Intégration : FITS mono/OSC, masters, pipeline complet, relocalisation, migrations, crash, annulation et reprise, OOM injecté, disque plein, driver absent, cache invalide.
- Performance : 10/100/1 000/10 000 frames selon capacité disque ; jeu métadonnées 100 000 ; résolutions 12/24/45 MP ; mesurer temps end-to-end, débit par phase, RAM, VRAM, disque, I/O, temps kernel, qualité. Comparer CPU/GPU et Siril sur mêmes sources et algorithmes comparables, avec versions, réglages, matériel, warm/cold cache et répétitions publiés. Pas de chiffre inventé.
- Matériel initial : RTX 3090 24 Go, RAM 32 Go, NVMe ; simuler budgets 4/8/12 Go sur 3090 sans prétendre émuler les performances des autres cartes ; tester matériel distinct ensuite.
- UI : captures Rune, états d'erreur, clavier, focus, HiDPI, 1280×720, 1920×1080, 3440×1440 et 5120×1440. Cible 60 fps d'interaction sur machine de référence et latence input p95 < 100 ms pendant job, à mesurer ; aucun scan/décodage bloquant le thread UI.
- Acceptation ressources : pour plan accepté, mesurer allocations suivies sous budget ; si pression externe réduit la mémoire libre, replanifier/pause au point sûr. Vérifier absence de fuite après plusieurs jobs et annulations. Estimation pic validée contre mesures, publier erreurs et ajuster marges ; cible initiale ne pas sous-estimer sur fixtures de validation.

## 14. CLI et packaging
Commandes cibles : `epicphoton doctor`, `project create`, `import`, `analyze`, `plan`, `run`, `resume`, `export`, `benchmark` ; `--json` pour résultats structurés et logs sur stderr ; code retour stable ; SIGINT annulation propre ; aucune dépendance UI. Doctor vérifie pilote, GPU, capacité, bibliothèques, répertoires, droits et espace. Build Windows MSVC et Linux ; PTX/cubin précompilés quand possible, NVRTC optionnel si nécessaire ; définir version minimale de pilote après tests. Runtime CUDA redistribué uniquement selon licence, pas d'installation implicite du toolkit complet chez utilisateur. CI format/clippy/tests CPU sans GPU, job CUDA sur runner équipé, tests Rune et packaging. Releases signées selon faisabilité, SBOM, checksums et Cargo.lock. Pas de versions prétendument testées avant exécution réelle.

## 15. Roadmap ordonnée et portes de sortie
| Phase | Livrable | Gate |
|---|---|---|
| 0 — spikes | Rune Windows, viewport texture, CUDA kernel, NVML, interop via copie, design system, formats FITS | Build et démo sur GPU réel ; limites Rune documentées |
| 1 — vertical slice | CLI + UI Rune, import FITS, moyenne CUDA/CPU, préflight, cache, export FITS | Dataset excédant VRAM sous budget, comparaison CPU |
| 2 — ciel profond | Masters, RAW/CFA, métriques, alignement, normalisation, sélection | Pipeline réel et tests vérité terrain |
| 3 — robustesse | Sigma clipping global, médiane exacte out-of-core, checkpoints, pause/reprise, resource inspector | Invariance lots/tuiles, OOM et disque plein injectés |
| 4 — studio | Développement non destructif, histogrammes, courbes, comparaison, export TIFF/PNG, UX polish | Parcours complet, captures et tests interaction |
| 5 — avancé | Drizzle, mosaïques, LRGB/narrowband, astrométrie, batch, DAG éditable | Qualité scientifique et validation par fonctionnalité |
| 6 — extensions | IA locale optionnelle, Voie lactée, lucky imaging planétaire, multi-GPU | ADR dédiés, provenance et aucune invention silencieuse |

MVP publiable = phases 0–4 avec ensemble de formats et algorithmes réellement supportés documenté ; livrer des incréments utilisables dès phase 1. L'IA, multi-GPU et planétaire ne bloquent pas le MVP. Toute fonctionnalité annoncée doit être opérationnelle, pas seulement un écran.

## 16. Risques, alternatives et décisions ouvertes
- Rune jeune : épingler commit, adapter UI, tester composants manquants ; si blocage majeur, documenter et proposer contribution upstream, ne pas remplacer sans validation.
- CUDA propriétaire NVIDIA : accélération forte mais dépendance pilote et licences ; CPU de référence ; Vulkan/ROCm éventuels via ADR séparé.
- Partage wgpu/CUDA : complexité et compatibilité ; copie bornée initiale, zero-copy non garanti.
- Médiane/sigma clipping à grande échelle : coût I/O et passes ; exactitude prioritaire ; benchmark stratégies externes.
- SSD : espace et usure ; cache configurable, estimation, politique d'éviction sûre et compteurs d'écriture.
- Compatibilité RAW/FITS et fidélité : tester vrais fichiers licenciés ; ne pas annoncer tous appareils sans preuve.
- Licence produit, nom commercial, version précise CUDA/Rune, format projet et compatibilité de distribution : à confirmer. Aucun benchmark ni prototype n'a été exécuté dans le cadre de cet ADR.
- Alternatives rejetées : Tauri/Electron pour UI (contrainte native Rune), tout charger en VRAM (non scalable), traitement par moyennes de lots pour statistiques non associatives (inexact), wrapper Siril (pas de moteur indépendant), IA générative par défaut (fidélité scientifique).

## 17. Instructions impératives pour l'agent de développement
1. Lire cet ADR et les instructions upstream Rune. Créer AGENTS.md, ADR index et backlog par phases. Inspecter le dépôt existant avant de modifier ; ne pas écraser le travail utilisateur.
2. Épingler la révision Rune et dépendances après spike ; vérifier compilation réelle. Documenter les commandes exactes et les limitations. Ne pas inventer d'API.
3. Implémenter une vertical slice complète avant de multiplier les écrans. Ne pas utiliser de métriques mockées en production ; fixtures clairement séparées.
4. Concevoir le Resource Manager dès le premier kernel : budgets, preflight, allocations, tuiles, événements. Aucun hard cap sur le nombre de frames, aucun downgrade silencieux.
5. Développer les algorithmes avec références CPU, fixtures et tests GPU. Ne pas copier du code GPL dans une licence permissive sans audit ; utiliser les références scientifiques/documentaires pour spécifier une implémentation indépendante.
6. Respecter les tokens et la composition Rune ; construire des composants réels, aucune interface web. Captures vérifiées à plusieurs résolutions, états vides/erreurs/chargement.
7. À chaque phase : cargo fmt, clippy, tests, benchmark pertinent, mise à jour README et journal des décisions. Signaler tests non exécutés et raisons ; ne jamais annoncer un succès non vérifié.
8. Les changements majeurs de stack, algorithme approximatif, licence, format persistant ou scope nécessitent un ADR complémentaire. Prioriser sûreté des originaux, exactitude, stabilité mémoire et fluidité.

## 18. Références techniques
- Rune : https://github.com/anomalyco/rune — framework natif GPU, dépendance à épingler.
- cudarc : https://docs.rs/crate/cudarc/latest — bindings CUDA, cuFFT et NVRTC ; API/version à vérifier au build.
- NVIDIA CUDA : https://docs.nvidia.com/cuda/ — référence driver, streams, mémoire et kernels.
- NVIDIA NVML : https://developer.nvidia.com/management-library-nvml — télémétrie, disponibilité selon plateforme.
- Siril stacking : https://siril.readthedocs.io/en/stable/preprocessing/stacking.html
- Siril registration : https://siril.readthedocs.io/en/stable/preprocessing/registration.html
- Siril drizzle : https://siril.readthedocs.io/en/stable/preprocessing/drizzle.html
- FITS standard : https://fits.gsfc.nasa.gov/fits_standard.html

Les documentations Rune, cudarc et Siril ci-dessus ont été consultées pour cadrer cet ADR ; les autres liens sont des références à vérifier lors de l'implémentation. Ce document spécifie des décisions et des objectifs, pas un état de réalisation.
