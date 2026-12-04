# EpicPhoton

**Un studio d'astrophotographie natif, local, conçu pour le GPU.** Moteur Rust · NVIDIA CUDA · interface native [Rune](https://github.com/anomalyco/rune). *Chaque photon compte.*

🇬🇧 [English version](README.md) · Spécification : [ADR-001](docs/adr/ADR-001-epicphoton.md) · Décisions : [docs/adr](docs/adr/README.md) · État : [roadmap](docs/roadmap.md)

![M42 développée par EpicPhoton avec les couleurs Gaia](docs/images/m42-gaia.jpg)
*M42 et le Running Man : 134 × 30 s, Canon 40D (défiltré), calibrées, alignées, empilées en sigma-clipping et développées automatiquement ; couleurs calibrées sur 238 étoiles Gaia DR3 après résolution astrométrique du champ en aveugle.*

EpicPhoton transforme un dossier de session (lights, darks, flats, bias) en image finie : conversion des RAW, masters de calibration, dématriçage, alignement sur les étoiles, empilement exact sur GPU, et une étape Develop non destructive. Il fonctionne entièrement hors ligne, ne modifie jamais les originaux, ne cache aucun compromis de qualité et rapporte ce qu'il a mesuré. Chaque chiffre de cette page a été mesuré sur la machine décrite dans [Mesures](#mesures), avec sa méthode.

---

## Sommaire

- [Résultats sur de vraies sessions](#résultats-sur-de-vraies-sessions)
- [Le Studio](#le-studio)
- [Chaîne de traitement](#chaîne-de-traitement)
- [Comment ça marche — les calculs](#comment-ça-marche--les-calculs)
- [Mesures](#mesures)
- [Principes](#principes)
- [Compiler et utiliser](#compiler-et-utiliser)
- [Limites et suite](#limites-et-suite)
- [Crédits et licences](#crédits-et-licences)

---

## Résultats sur de vraies sessions

Les trois sessions ont été traitées par `epicphoton auto`, sans aucun réglage manuel. À gauche, la référence est le traitement précédent de ces mêmes données par l'auteur, avec d'autres logiciels.

**M42 — 134 × 30 s, Canon EOS 40D (défiltré), CR2**

![Orion : référence et EpicPhoton](docs/images/compare-orion.jpg)

**IC 1805 (nébuleuse du Cœur) — 420 × 10 s, Seestar, filtre anti-pollution, FITS**

![IC 1805 : référence et EpicPhoton](docs/images/compare-ic1805.jpg)

L'étirement automatique a mesuré un signal étendu faible et a relevé le fond à 0,16 de la pleine échelle (contre 0,04 sur Orion), pour que la nébuleuse ressorte de 10 % au-dessus du ciel. Les couleurs viennent de 425 étoiles Gaia.

**M31 — 10 poses binnées.** Les fichiers déclarent une matrice GBRG que leurs pixels ne contiennent plus ; EpicPhoton l'a détecté et les a traités en monochrome.

![M31 : référence et EpicPhoton](docs/images/compare-m31.jpg)

<details>
<summary>Résultats en taille réelle</summary>

![IC 1805](docs/images/ic1805.jpg)
![M31](docs/images/m31.jpg)
![M42, couleur automatique (étoile médiane)](docs/images/m42-auto.jpg)

</details>

---

## Le Studio

L'application de bureau (Rune, native, sans vue web) : un rail des étapes (Import → Analyze → Calibrate → Align → Stack → Develop → Export), la vue, et le panneau de l'étape en cours. Les calculs lourds tournent sur un fil de l'Engine ; l'interface ne lit jamais de fichier et n'attend jamais.

| | |
|---|---|
| ![Develop avec la tirette étoile médiane / Gaia](docs/images/studio-gaia-split.jpg) **Develop** : cocher « Gaia star colours » calcule les deux calibrations et ouvre une tirette, étoile médiane à gauche, Gaia à droite. | ![Preflight du Stack](docs/images/studio-stack.jpg) **Stack** : avant tout calcul, le preflight affiche les pics estimés de VRAM, de RAM et de disque face aux budgets. |
| ![Avant / après](docs/images/studio-before-after.jpg) **Compare** avec le stack non traité (touche B). | ![Masque d'étoiles](docs/images/studio-star-mask.jpg) **Star mask** : les étoiles mesurées, exclues du Détail et érodées par la réduction d'étoiles. |
| ![Courbes et historique](docs/images/studio-curves.jpg) **Courbes** (cubiques monotones) sur l'histogramme, avec historique annulable. | ![Import](docs/images/studio-import.jpg) **Import** : un bouton lit le dossier de session et remplit chaque type d'image d'après les noms des sous-dossiers. |
| ![Rendu](docs/images/studio-rendering.jpg) Les aperçus se calculent en arrière-plan ; une modification de courbe prend 0,04 s. | ![Réglages](docs/images/studio-settings.jpg) **Réglages** : budgets, thème, catalogue Gaia intégré. |

---

## Chaîne de traitement

```mermaid
flowchart LR
  A["Dossier de session<br/>lights · darks · flats · bias"] --> B["RAW → FITS capteur<br/>16 bits CFA"]
  B --> C["Masters<br/>bias · dark · flat"]
  C --> D["Calibration<br/>(L − D) / F"]
  D --> E["Dématriçage<br/>Bayer / X-Trans"]
  E --> F["Analyse<br/>étoiles · FWHM · bruit"]
  F --> G["Alignement<br/>triangles + RANSAC<br/>Lanczos-3"]
  G --> H["Normalisation + poids"]
  H --> I["Empilement CUDA<br/>moyenne · σ-clip · médiane exacte<br/>par bandes hors mémoire"]
  I --> J["Develop<br/>fond · couleur · déconvolution<br/>bruit · étirement · courbes"]
  J --> K["PNG / TIFF 16 bits<br/>+ FITS linéaire + manifeste"]
```

Calibration, dématriçage, luminance, reprojection et empilement tournent sur le GPU ; chaque noyau a son équivalent CPU (`photon-cpu`) et un test GPU contre CPU.

---

## Comment ça marche — les calculs

### 1. Calibration ([ADR-005](docs/adr/ADR-005-calibration.md))

Les masters sont combinés par groupe (type FITS, géométrie, gain, matrice CFA, pose, filtre). Chaque flat est corrigé par son dark flat (ou le bias), mis à l'échelle par l'inverse de sa médiane et combiné ; chaque canal est ensuite divisé par sa propre moyenne, si bien que le master flat $\hat F$ vaut 1 en moyenne. Les lights sont calibrées par

$$L' = \frac{L - D}{\hat F}$$

avec $D$ le master dark brut (qui contient déjà le bias) ou, sans darks, le master bias. Les valeurs négatives sont conservées. Un échantillon non fini, ou un flat inférieur à 0,05, devient **NaN** (manquant), jamais 0. Sur une session synthétique au bias, au courant d'obscurité, au vignetage et aux poussières connus, l'erreur RMS passe de 514,1 ADU à 10,80 ADU, et le rapport de fond coin/centre de 0,729 à 0,984 (vérité : 1,000).

### 2. Analyse des étoiles

Le fond est un maillage de médianes exactes par cellules de 64 px (interpolation bilinéaire), avec son bruit σ ; la détection se fait à 5 σ. Pour chaque étoile, on mesure le flux au-dessus du fond, le pic, et les moments d'ordre 2 $\mu_{xx}, \mu_{yy}, \mu_{xy}$, dont les valeurs propres $\lambda_1 \ge \lambda_2$ donnent

$$\mathrm{FWHM} = 2\sqrt{2\ln 2}\,\sqrt{\tfrac{\lambda_1+\lambda_2}{2}}, \qquad e = \sqrt{1 - \lambda_2/\lambda_1}$$

Sont rejetés et comptés : pixels chauds (FWHM < 1 px), traînées (e > 0,8), étoiles touchant le bord ou des échantillons manquants, et candidats situés dans la fenêtre d'une étoile plus brillante. Le SNR est limité par le fond : $\text{flux}/(\sigma\sqrt{n_{pix}})$.

### 3. Alignement ([ADR-008](docs/adr/ADR-008-preparation-registration-develop.md))

Les triangles des étoiles les plus brillantes sont décrits par les rapports de leurs côtés, invariants par translation, rotation et échelle. Les correspondances votent dans un RANSAC déterministe pour une similitude (ou une affinité, ou un miroir pour les retournements au méridien), affinée par moindres carrés sur toutes les paires. Les images sont reprojetées sur le GPU en **Lanczos-3**, $L(x)=\mathrm{sinc}(x)\,\mathrm{sinc}(x/3)$ pour $|x|<3$, borné contre les rebonds. Les pixels hors d'une image valent NaN, et une carte de couverture est conservée. **Rien n'est écrit entre la préparation et l'empilement** ([ADR-012](docs/adr/ADR-012-streamed-preparation.md)) : pour chaque bande, l'empileur lit seulement la fenêtre de chaque image source dont cette bande a besoin, puis la calibre, la dématrice, la reprojette et la normalise à la volée. Chaque étape travaille dans les coordonnées globales de l'image, donc le résultat est identique bit à bit à un empilement d'images alignées écrites sur le disque. Celles-ci ne sont écrites que sur demande (`--keep-aligned`). Sur 24 images synthétiques décalées de ±15 px et ±0,3°, le stack aligné garde une FWHM de 4,38 px (4,44 sur une seule image) et un SNR de 50,8 ; sans alignement, on obtiendrait une FWHM de 6,25 px et un SNR de 9,9.

### 4. Normalisation et poids

Pour chaque image, une échelle photométrique tirée des étoiles appariées, $s_i = 1/\mathrm{médiane}(F_{i,k}/F_{\mathrm{ref},k})$ (transparence, temps de pose). Pour chaque canal, un décalage tel que la médiane exacte du ciel, sur la zone que **toutes** les images couvrent (intersection de polygones convexes), mesurée sur les pixels propres de chaque image avant reprojection, égale celle de la référence. Les poids sont égaux, ou $w_i = 1/(\sigma_i s_i)^2$ ramenés à un maximum de 1. Tout est écrit dans le manifeste.

### 5. Empilement ([ADR-001 §6](docs/adr/ADR-001-epicphoton.md))

Pixel par pixel, sur **toutes** les images, jamais par paquets :

- **Sigma clipping** (κ_bas = κ_haut = 3, ≤ 10 itérations) : on calcule la moyenne $m$ et l'écart-type $s$ (en $n-1$) des valeurs gardées, on garde $[m-\kappa_{bas}s,\ m+\kappa_{haut}s]$, et on s'arrête quand plus rien ne change, qu'il reste moins de 3 valeurs ou que $s=0$. Le résultat est la moyenne **pondérée** $\sum w_i x_i / \sum w_i$ des valeurs gardées. Statistiques en FP64, sortie en FP32.
- **Médiane exacte** : compaction et quickselect sur GPU, avec des opérations arrondies séparément (sans FMA), **identique bit à bit** à l'équivalent CPU.
- **Hors mémoire** : quand l'entrée décodée dépasse le budget mémoire, l'image est découpée en bandes horizontales. Chaque bande contient les lignes de toutes les images, donc le rejet reste exact, et le résultat est identique bit à bit quelle que soit la taille des bandes (testé). Orion, par exemple : 16,35 Go décodés, 18 bandes.

Tolérance GPU contre CPU : décisions de rejet identiques, valeurs à un ulp FP32 près (1,2 × 10⁻⁷ en relatif). Écart mesuré dans les benchmarks : **0**.

### 6. Develop (non destructif)

Sur une copie du stack linéaire, dans cet ordre :

**Fond.** Une surface polynomiale (degré 1 ou 2) ajustée sur des médianes robustes de cellules, sans les cellules brillantes, puis soustraite (ou divisée, pour le vignetage). La **neutralisation** égalise le **niveau du ciel** de chaque canal, c'est-à-dire sa médiane sur la moitié la plus sombre de la luminance lissée (les mêmes pixels pour chaque canal). La balance des blancs pivote autour de ce ciel, $x' = b + (x-b)\,k$, donc un ciel neutre reste neutre. Avec la médiane du plan à la place, le ciel d'Orion sortait cyan ou rouge, parce que la nébuleuse tire la médiane vers le haut.

**Couleur.** Les plans couleur sont d'abord recalés sur le vert (aberration chromatique latérale). Ensuite, l'une de ces méthodes :

- *Matrice de l'appareil* : les sources RAW portent une matrice RGB capteur → sRGB pour la lumière du jour. Elle n'est gardée que si les étoiles la confirment, c'est-à-dire si l'étoile médiane demande moins de ×1,6 par canal. Un appareil défiltré échoue à ce test.
- *Étoile médiane blanche* : les multiplicateurs qui rendent neutre l'étoile médiane non saturée.
- *Calibration photométrique Gaia* ([ADR-010](docs/adr/ADR-010-photometric-colour-calibration.md)) : le champ est résolu astrométriquement. La couleur Gaia $BP-RP$ de chaque étoile appariée donne sa température (Mucciarelli & Bellazzini 2020). Un corps noir à cette température donne sa chromaticité CIE 1931 (ajustement de Wyman et al. 2013), convertie en sRGB linéaire par rapport au Soleil (blanc G2V). Pour chaque étoile, on calcule les multiplicateurs qui amènent sa couleur mesurée en photométrie d'ouverture à la couleur attendue ; le résultat est la médiane sur au moins 30 étoiles, avec sa dispersion. Sur Orion : 238 étoiles, dispersion 0,023 / 0,030 dex (R / B).

**Déconvolution** (Richardson–Lucy avec terme de fond, une PSF par canal) : une PSF de Moffat $I(r) = I_0\,[1+(r/\alpha)^2]^{-\beta}$ est ajustée sur les étoiles isolées ($\mathrm{FWHM} = 2\alpha\sqrt{2^{1/\beta}-1}$), puis on fait 20 itérations de

$$u \leftarrow u \cdot K^{\top} \circledast \frac{d}{K \circledast u + b}$$

avec l'amortissement de White sur le résidu filtré par la PSF : $U(x)=x^{N-1}\,[N-(N-1)x]$, $x = (K\circledast(d-\text{modèle}))^2/(T\,\sigma\,\lVert K\rVert_2)^2$, T = 2, N = 10, ce qui laisse le bruit intact. Un plancher anti-rebond est fixé au fond local, et les cœurs saturés ne sont pas touchés. 30 % de chaque aile est conservé, pour qu'une étoile brillante n'ait jamais de creux sombre entre son cœur et son halo.

![Déconvolution, version précédente et actuelle](docs/images/deconvolution-v7-vs-v9.jpg)

**Bruit.** Ondelettes à trous : $c_{j+1} = c_j \circledast h_j$, avec la B3-spline $h=[1,4,6,4,1]/16$ dilatée de $2^j$, et des couches $w_j = c_j - c_{j+1}$. Chaque couche est seuillée en douceur à $t_j = k_j\,\cdot \text{force}\cdot\sigma_j$, avec $\sigma_j = 1,4826\,\mathrm{MAD}(w_j)$ (exacte), sur la luminance et sur les plans de chrominance $x-L$. Ensuite, le nettoyage **adaptatif** mesure, couche par couche, le bruit que l'étirement choisi va *montrer* au niveau du ciel, en niveaux d'affichage ($255\,\sigma_j\,\mathrm{d}y/\mathrm{d}x$). Il n'enlève que ce qui dépasse une limite de perception (0,75/255 pour la couleur, 1,0/255 pour la luminance à partir de 4 px), grâce au résidu exact, en forme fermée, du seuillage doux d'un bruit gaussien. IC 1805 : marbrures de couleur à 8 / 16 px de 1,24 → 0,73 et 1,80 → 0,88 (/255). Orion est déjà sous la limite et n'est pas modifié.

**Étirement** (Lupton et al. 2004), qui préserve les couleurs :

$$y = \frac{\mathrm{asinh}(\beta x)}{\mathrm{asinh}\beta},\qquad x = \frac{L-\text{noir}}{\text{blanc}-\text{noir}}$$

Il s'applique à la luminance $L$, et chaque canal est multiplié par $y/x$, ce qui conserve les teintes. Le point noir vaut médiane + (−2,8)·σ, sans jamais écrêter plus de 0,1 % des pixels ; le point blanc est le 99,99ᵉ centile ; β est trouvé par dichotomie pour que le ciel tombe sur la cible. La cible **adaptative** relève le fond (de 0,04 jusqu'à 0,16 au plus) tant que le signal étendu faible (95ᵉ centile des médianes de blocs 8 × 8) ne ressort pas de 10 % au-dessus du ciel. La protection des hautes lumières fait passer les cœurs d'étoiles saturés au blanc neutre.

**Détail, réduction d'étoiles, courbes.** Le renforcement multi-échelle se fait dans l'espace $\mathrm{asinh}((L-\text{ciel})/3\sigma)$, sur les structures seulement, en laissant de côté les étoiles mesurées (pas de douves sombres). La réduction d'étoiles est une érosion en niveaux de gris dans des disques allant jusqu'au rayon mesuré de chaque étoile, jamais sous le fond local. Les courbes sont des cubiques monotones (Fritsch–Carlson) sur le rendu 16 bits.

### 7. Astrométrie et catalogue Gaia ([ADR-011](docs/adr/ADR-011-offline-catalogue-and-sky-position.md))

- **Projection gnomonique (TAN)** autour du centre du champ, $\xi, \eta$ à partir de (α, δ), plus des polynômes de distorsion **SIP** d'ordre 2–3 pour les grands champs, gardés seulement s'ils réduisent l'erreur RMS de 10 %.
- **Position** : tirée de l'en-tête FITS, d'un nom d'objet (CDS Sesame : seul le nom quitte la machine), ou trouvée **en aveugle**.
- **Résolution aveugle** (Lang et al. 2010) : un quadruplet d'étoiles est codé par les positions de C et D dans le repère où A = (0, 0) et B = (1, 1), mises sous forme canonique. On obtient un code de 4 nombres, invariant par translation, rotation et échelle. L'index contient 7 492 751 quadruplets couvrant tout le ciel, en cinq tailles (0,5° à 16°). Les 30 étoiles les plus brillantes de l'image donnent des quadruplets, codés directement et en miroir. Chaque correspondance donne une similitude, donc un centre et une échelle ; les hypothèses les plus votées sont vérifiées par le solveur complet (au moins 25 paires). Orion, sans aucune position : 201 quadruplets concordants, 390 étoiles appariées, 2,73″/px, soit la même réponse qu'avec le nom de l'objet. IC 1805, pointage retiré de l'en-tête : 94 quadruplets, 811 paires, la même solution que via l'en-tête.
- **Catalogue intégré** : toutes les étoiles Gaia DR3 plus brillantes que G = 12 (3 087 821 étoiles, 43,3 Mo, licence CC BY-SA 3.0 IGO) sont **dans l'exécutable**, si bien que tout cela fonctionne hors ligne. Les étoiles plus faibles, utiles aux petits champs, sont téléchargées champ par champ et gardées en cache.

### 8. Gestionnaire de ressources ([ADR-001](docs/adr/ADR-001-epicphoton.md))

Chaque grosse allocation (mémoire GPU, tampons hôte, sorties) réserve ses octets sur un registre **avant** d'allouer. Un plan qui ne tient pas dans les budgets est refusé avec la raison et une solution, jamais dégradé en silence. Le preflight affiche les pics estimés, la mémoire disponible, les budgets et le disque ; le calcul rapporte ensuite les pics mesurés. La télémétrie en direct (NVML + système) n'attribue jamais à EpicPhoton la mémoire des autres applications.

---

## Mesures

Machine : NVIDIA RTX 3090 24 Go (pilote 610.88), AMD Ryzen 9 3900X, 32 Go de RAM, NVMe, Windows 11, compilation release, Rust 1.99.1, PTX issu de nvcc 12.9. Méthode pour les temps : une passe de chauffe, puis la médiane de trois, sauf mention contraire.

**Empilement** (FITS 16 bits synthétiques, de bout en bout, décodage et transferts compris ; [benchmarks](benchmarks/README.md)) :

| Données | Algorithme | CUDA | CPU | CPU / CUDA | Écart max. |
|---|---|---:|---:|---:|---:|
| 48 × 6000×4000 | moyenne | 0,451 s | 1,033 s | 2,3× | 0 |
| 48 × 6000×4000 | σ-clip κ 3/3 | 1,007 s | 2,062 s | 2,0× | 0 |
| 400 × 6000×4000 (19,2 Go) | σ-clip κ 3/3 | 10,672 s | 20,679 s | 1,9× | 0 |

**Sessions complètes** avec `epicphoton auto` (une passe, temps réel) :

| Session | Images | Total | Remarques |
|---|---|---:|---|
| IC 1805 (FITS Seestar) | 420 × 10 s | 394 s | préparation + empilement 349 s, développement 45 s |
| M42 (CR2 Canon) | 134 × 30 s | 309 s | conversion RAW 31 s ; d'autres calculs tournaient en même temps, c'est donc un majorant |
| M31 (FITS binnés) | 10 | 13 s | |

**Disque d'un empilement préparé** (IC 1805, 420 FITS Seestar de 2117×3799, 6,49 Go ; `stack --register --algo sigma` ; espace libre du volume de sortie relevé toutes les 0,25 s ; une passe de chauffe, puis trois passes par mode, en alternance) :

| | Images alignées sur disque (`--keep-aligned`) | Bandes préparées à la volée (par défaut, [ADR-012](docs/adr/ADR-012-streamed-preparation.md)) |
|---|---:|---:|
| Pic de disque (résultat compris) | 42,2 Go | **0,4 Go** |
| Image empilée | — | identique bit à bit (0 échantillon différent sur 24,9 M, aux trois passes) |
| RAM en plus pour la préparation | une image à la fois | 0,27 Go (pic mesuré du registre) |
| Temps réel, médiane de 3 | 653 s | 488 s |

La machine servait à d'autres calculs GPU pendant ces mesures (une passe en flux a pris 745 s) : les temps montrent « pas plus lent », pas une accélération mesurée. Par rapport à la version précédente (`auto`, mêmes réglages), le seul changement numérique vient du fond de ciel mesuré sur les pixels d'origine : décalages par image modifiés de 0,005 σ (médiane), empilement décalé uniformément de −0,08 à −0,10 σ, et 0,003 % des pixels de plus de 1 σ (décisions de rejet sigma à la limite) ; aucune différence visible en 1:1 sur les images développées.

**Empilement à la volée sur le GPU** (même session et même commande, 2026-12-03 ; GPU au repos, une passe de chauffe puis trois passes par version, alternées, médiane ; [méthode et tous les compteurs](docs/adr/ADR-012-streamed-preparation.md#gpu-demosaicing-and-two-streams-2026-12-03)) : les bandes sont désormais aussi dématricées sur le GPU, et deux flux GPU recouvrent les copies et les calculs.

| | v0.1.0 | Maintenant |
|---|---:|---:|
| Étape d'empilement | 147,9 s | **50,3 s** (2,94×) |
| … dont attente des bandes préparées | 139,5 s | 43,0 s |
| Dématriçage CPU (secondes-fil) | 2062 | 0 |
| Exécution complète (temps réel) | 306,3 s | **173,3 s** |
| Pic de VRAM (= prévol) | 1108 Mo | 1240 Mo |
| Résultat (stack et ses trois cartes) | — | identique bit à bit, les trois paires |

L'exécution complète comprend les passes de préparation, elles aussi mesurées 36 s plus courtes (157,5 → 121,6 s) alors que leur code n'a pas changé et que leur première passe prend le même temps dans les deux versions ; cette part n'est pas revendiquée comme un gain.

**Passes de préparation en recouvrement** (même session et même commande, 2026-12-04 ; même méthode ; [détails](docs/adr/ADR-012-streamed-preparation.md#overlapped-preparation-passes-2026-12-04)) : les passes 1 et 2 lisent les images suivantes, font le travail GPU de l'image en cours et analysent jusqu'à six images à la fois, au lieu d'une image après l'autre.

| | v0.1.1 | Maintenant |
|---|---:|---:|
| Passes de préparation 1 + 2 | 116,3 s | **39,8 s** (2,92×) |
| … passe 1 (étoiles) / passe 2 (fonds de ciel) | — | 20,6 s / 19,1 s |
| Empilement (inchangé) | 52,2 s | 52,1 s |
| Exécution complète | 169,9 s | **93,3 s** (1,82×) |
| RAM des images en vol | une image | 1792 Mo (6 images) |
| Pic de mémoire du processus | 4926 Mo | 4930 Mo |
| Résultat (stack, cartes, rapports par image) | — | identique bit à bit, trois paires sur trois |

**Aperçu du Studio après une modification** (Orion, 3865 × 2561 RGB, déconvolution en cache), toujours identique bit à bit à un rendu sans cache :

| Modification | Avant optimisation | Maintenant |
|---|---:|---:|
| point de courbe | 27,7 s | **0,036 s** |
| réduction d'étoiles / détail | 11,5 s | **2,0 s** |
| saturation | 11,5 s | **2,8 s** |
| réduction de bruit | 11,6 s | **8,4 s** |
| point noir | 12,8 s | **9,4 s** |

**Gaia** : l'index aveugle du pack intégré se construit en 13,1 s (pic de mémoire de travail : 560 Mo). Le pack lui-même a demandé environ 35 minutes de téléchargement depuis les services TAP publics, d'où le choix de l'intégrer au programme.

**Tests** : 168 tests automatiques (GPU contre CPU, invariance hors mémoire, empilement à la volée contre images écrites, identité bit à bit avec et sans cache par empreintes enregistrées, fichiers hostiles, comptabilité des registres), `cargo clippy` sans avertissement.

---

## Principes

1. **Que de la vraie science** : aucun algorithme simulé ni métrique factice dans le code de production ; les données synthétiques sont étiquetées et restent dans les tests.
2. **Aucune perte de qualité silencieuse** : un plan exact qui ne tient pas est refusé avec la raison ; une approximation demande une décision et un choix de l'utilisateur. Les médianes ne sont jamais moyennées par paquets.
3. **Aucune limite artificielle** : pas de plafond sur le nombre d'images ni sur leur taille ; les limites physiques sont des erreurs explicites.
4. **Les originaux sont en lecture seule** : les sorties sont écrites à côté sous un nom temporaire puis renommées, et jamais à l'intérieur des dossiers sources.
5. **Manquant ≠ noir** : les échantillons manquants restent NaN de bout en bout ; l'affichage ne modifie jamais les données linéaires.
6. **Jamais de succès non testé** : aucun gain annoncé sans mesure, et chaque chiffre vient avec sa méthode et son matériel.

---

## Compiler et utiliser

Prérequis : Rust 1.99 (MSVC), outils de compilation C++ de Visual Studio, un pilote NVIDIA compatible CUDA 12.9. Le kit CUDA n'est nécessaire que pour modifier les noyaux (le PTX est versionné).

```powershell
cargo build --release -p epicphoton-cli -p epicphoton-desktop
target\release\epicphoton-studio.exe            # le Studio
target\release\epicphoton.exe doctor            # GPU, pilote, budgets
```

**Une session complète en une commande** (sous-dossiers `lights`, `darks`, `flats`, `bias`/`offset`, `darkflats`) :

```powershell
target\release\epicphoton.exe auto D:\session -o D:\session-out --json
```

**Pas à pas :**

```powershell
target\release\epicphoton.exe stack D:\session\lights -o out\stack.fits --algo sigma --register
target\release\epicphoton.exe develop out\stack.fits -o out\stack.png --background gradient --neutralize `
    --star-color --photometric-colour --blind
```

Entrées : FITS (8/16/32/64 bits, flottants, BZERO/BSCALE, BLANK, extensions IMAGE), TIFF/BigTIFF non compressés, XISF monolithiques, et RAW d'appareils photo (CR2, CR3, NEF, ARW, RAF, RW2, ORF, PEF, DNG…). Sorties : FITS linéaire 32 bits avec cartes de couverture et de rejet et un manifeste de provenance JSON ; PNG/TIFF 16 bits avec un fichier de paramètres.

---

## Limites et suite

- La déconvolution (~14 s sur 10 Mpx, une fois par stack) et la réduction de bruit tournent sur le CPU ; une version GPU demande une FFT et une sélection exacte maison.
- La résolution aveugle demande des champs de plus de 0,7° environ avec le catalogue intégré G ≤ 12.
- Pas encore : base de projet, points de reprise, drizzle, mosaïques, combinaison bande étroite / LRGB.
- Liste complète et état : [roadmap](docs/roadmap.md) ; décisions de conception et résultats négatifs : [ADR](docs/adr/README.md).

---

## Crédits et licences

- Code : MIT OU Apache-2.0 ([LICENSE-MIT](LICENSE-MIT), [LICENSE-APACHE](LICENSE-APACHE)). Les dépendances des programmes sont sous licences permissives, vérifiées par `cargo deny check licenses` ([deny.toml](deny.toml)), sauf le décodage des RAW d'appareil photo : **Rawler** (projet dnglab), sous **LGPL 2.1**, lié en statique. Chaque version publiée fournit donc les sources de Rawler, les sources complètes de cette version et la marche à suivre pour recompiler EpicPhoton avec un Rawler modifié ([licenses/RAWLER.md](licenses/RAWLER.md), [ADR-007](docs/adr/ADR-007-camera-raw-import.md)) ; l'archive des programmes contient `THIRD-PARTY-LICENSES.txt`.
- Catalogue d'étoiles : **Gaia DR3**, mission Gaia de l'Agence spatiale européenne, traitée par le Gaia Data Processing and Analysis Consortium (DPAC) ; Gaia Collaboration, Vallenari et al. 2023, A&A 674, A1. Le pack intégré (`assets/gaia/`) est partagé sous **CC BY-SA 3.0 IGO** — voir [sa notice](assets/gaia/NOTICE.md).
- Résolution des noms d'objets : CDS Sesame (Strasbourg).
- Méthodes : Richardson 1972, Lucy 1974, White 1994, Snyder et al. 1993 (déconvolution) ; Lupton et al. 2004 (étirement arcsinh) ; Lang et al. 2010 (astrométrie aveugle) ; Mucciarelli & Bellazzini 2020 (couleur–température) ; Wyman et al. 2013 (ajustement CIE) ; Fritsch & Carlson 1980 (courbes monotones).
