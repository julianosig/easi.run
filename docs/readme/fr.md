<div align="center">

<a href="https://easi.run/fr/"><img src="../../site/public/favicon.svg" width="72" alt="easi.run"></a>

# easi.run

**Une navigation vraiment sûre pour vous et vos agents.**

Donnez à chaque agent son propre vrai Chrome, sur votre propre serveur. Suivez-le en direct, et prenez la main en un
clic quand il bute sur une connexion, un code 2FA ou un CAPTCHA. Puis rendez-lui la main.

[![CI](https://github.com/julianosig/easi.run/actions/workflows/ci.yml/badge.svg)](https://github.com/julianosig/easi.run/actions/workflows/ci.yml)
[![License: AGPL-3.0](https://img.shields.io/badge/license-AGPL--3.0-2457f5)](../../LICENSE)
[![GitHub stars](https://img.shields.io/github/stars/julianosig/easi.run?style=flat&color=f06445)](https://github.com/julianosig/easi.run/stargazers)
[![Last commit](https://img.shields.io/github/last-commit/julianosig/easi.run)](https://github.com/julianosig/easi.run/commits/main)
[![Built with Rust](https://img.shields.io/badge/built_with-Rust-b7410e?logo=rust)](https://www.rust-lang.org)
[![MCP](https://img.shields.io/badge/MCP-built--in-6e56cf)](https://docs.easi.run/fr/#/agents)

<a href="https://www.producthunt.com/products/easi-run?utm_source=badge-follow&utm_medium=badge&utm_source=badge-easi&#0045;run" target="_blank"><img src="https://api.producthunt.com/widgets/embed-image/v1/follow.svg?product_id=1362215&theme=light" alt="easi&#0046;run - Truly&#0032;secure&#0032;browser&#0032;sessions&#0032;for&#0032;you&#0032;and&#0032;your&#0032;agents&#0046; | Product Hunt" style="width: 250px; height: 54px;" width="250" height="54" /></a>

[**▶ Essayez la démo en direct**](https://easi.run/demo/?locale=fr) · [Fonctionnalités](https://easi.run/fr/#features) ·
[Documentation](https://docs.easi.run/fr/) · [Démarrage rapide](#démarrage-rapide) · [Comparer](https://easi.run/fr/compare/)

[English](../../README.md) · [Português (Brasil)](pt-BR.md) · [Español](es.md) · [简体中文](zh-CN.md) · [हिन्दी](hi.md) ·
Français · [Deutsch](de.md) · [日本語](ja.md) · [Русский](ru.md) · [Bahasa Indonesia](id.md) · [한국어](ko.md)

<a href="https://easi.run/fr/"><img src="https://easi.run/film/fr-e8b8250aeed988f0.avif" alt="Votre agent se fait sans cesse déconnecter ? easi.run règle tout ça. Chaque agent a son propre Chrome, sur votre serveur. Pour les sites, c’est un navigateur ordinaire." width="860"></a>

</div>

## Qu'est-ce que c'est ?

Les agents qui utilisent le web ont besoin d'un navigateur. La plupart des équipes en louent un à l'heure à un service
cloud, ou assemblent un Chrome headless et un serveur VNC. easi.run est une troisième voie : **une commande le lance sur
votre propre serveur Linux**, et dès lors chaque agent reçoit un Google Chrome isolé, neuf ou avec vos connexions
enregistrées, et vous recevez une fenêtre en direct sur chacun.

Quand l'agent bloque sur quelque chose que seule une personne peut faire, vous prenez la main depuis la barre de la
session. L'agent attend. Vous tapez le mot de passe, approuvez la demande 2FA ou résolvez l'énigme. Vous lui rendez la
main, et l'agent continue.

## Pourquoi on l'utilise

- 💸 **Pas de facture à l'heure.** Il tourne sur votre serveur : vous payez le serveur, et rien d'autre.
- 🙋 **Une personne peut intervenir.** Un clic pour prendre la main, et l'agent attend que vous la lui rendiez.
- 🔔 **Votre agent vous prévient quand il a besoin de vous.** Devant une connexion ou un CAPTCHA, il vous demande et dit
  pourquoi : sa session affiche *Vous attend* avec l'heure, et un webhook signé peut prévenir Slack, Discord ou votre
  propre outil. Prenez la main puis rendez-la, et il reprend ; Passer, et on lui dit de continuer sans vous ([comment](https://docs.easi.run/fr/#/agents)).
- 🔑 **Restez connecté.** Une session persistante restaure vos connexions, les données des sites (hors caches),
  l'historique et les préférences à chaque reprise, sur tout site qui vous garde connecté quand Chrome se ferme,
  chiffrés avec une clé que seul votre mot de passe déverrouille ([comment](../security.md#boundaries)). Une mise à jour
  enregistre d'abord celles qui tournent, et si un enregistrement échoue, la session le dit.
  Après la mise à jour, les sessions qui étaient en cours redémarrent dès que vous saisissez votre mot de passe, et un
  chat qui était ouvert se rouvre sur la conversation qu’il avait.
- 🔒 **Votre mot de passe reste à vous.** Votre agent ne lit jamais le contenu d'un champ de mot de passe, sauf si
  vous lui autorisez des scripts dans la page. Tant que vous avez la main, l'agent attend et ne voit rien ; quand vous la
  rendez, il voit la page telle que vous l'avez laissée, et le texte exact que vous avez tapé ou collé, de quatre
  caractères ou plus, devient `[redacted]` dans ce qu'il lit ([comment](../security.md#boundaries)).
- 🧱 **Chaque navigateur dans son propre bac à sable.** Ses propres conteneurs, aucun réseau à lui, aucun accès à votre
  réseau privé, et le Web public en HTTPS uniquement : un site sans HTTPS ne s'ouvre donc pas, sauf si vous autorisez des parties de votre réseau ([modèle de sécurité](../security.md)).
- 🕵️ **Un vrai Chrome que les sites traitent comme un vrai Chrome.** Google Chrome lui-même, propre sur BrowserScan,
  sannysoft et le détecteur de bots de rebrowser ([ce que voient les sites](../stealth.md)).
- 📁 **Fichiers, son et presse-papiers, tout simplement.** Glissez un fichier sur la page, choisissez-en un avec le
  propre bouton d'envoi de la page, recevez les téléchargements directement dans votre dossier Téléchargements, écoutez
  la page, et copiez-collez dans les deux sens.
- 🎥 **Enregistrez une session** sur le serveur en haute qualité, avec votre caméra et votre micro si vous le souhaitez.
- 🧾 **Voyez ce qui s'est passé en votre absence.** Chaque session garde une chronologie des actions de son agent : qui
  a fait chacune et son résultat, la saisie comptée en caractères. Avec l'enregistrement activé, comme par défaut, vous
  revoyez aussi l'écran de l'agent ([comment](https://docs.easi.run/fr/#/sessions)). Les deux restent chiffrées sur votre serveur et survivent à un redémarrage.
- 💬 **Discutez avec votre propre agent à côté de la page.** Ouvrez votre Claude Code, Codex ou Antigravity dans un terminal
  au-dessus d’une session, sur votre propre compte : en bas ou en barre latérale, redimensionnable et en partie
  transparent, retrouvé comme vous l’avez laissé. Un compte s’ouvre dans plusieurs sessions. Il n’atteint que ce
  navigateur et ne peut pas agir tant que vous avez le contrôle ([comment](https://docs.easi.run/#/sessions)).
- 🔍 **Lit la structure d'une page, sans être vu.** Votre agent lit n'importe quelle partie d'une page par sélecteur
  CSS, dans un monde que la page ne voit pas. Activez les outils de développement sur une session, et il peut aussi y
  exécuter des scripts ; les sites peuvent le remarquer ([comment](https://docs.easi.run/fr/#/agent)).
- 🤖 **Se branche sur votre agent.** Un [serveur MCP](https://docs.easi.run/fr/#/agents) intégré pour Claude Code,
  Codex et tout client MCP : sur votre serveur ou via SSH sans jeton, ou via HTTPS avec un jeton par agent. Les mêmes
  outils via une simple API REST. L'installateur l'ajoute à Claude Code pour vous quand Claude Code est présent et n'a
  aucun autre serveur nommé `easi`.
- 📂 **Les téléchargements et envois de votre agent.** Il enregistre ce que la page télécharge et envoie ses propres
  fichiers, comme une image qu'il a créée. Par défaut il vous demande avant chaque fichier ; dans Paramètres, vous
  pouvez toujours les autoriser ou les refuser ([comment](https://docs.easi.run/fr/#/agents)).
- 🌍 **Votre propre proxy par session**, vérifié avant usage, avec le fuseau horaire et les langues du navigateur
  suggérés d'après son point de sortie.
- ⚡ **Notre propre moteur de streaming, pas du VNC.** Un compositeur écrit en Rust dessine Chrome et le diffuse : le
  contenu immobile en tuiles sans perte, une page qui défile en déplacements de l'image que vous avez déjà quand c'est
  plus léger, le mouvement plus lourd en vidéo (AV1 par défaut), via UDP là où votre réseau le permet. Un texte net, une
  vidéo fluide, et une fraction de la bande passante d'un flux VNC (chiffres plus bas).
- 🪶 **Plus de navigateurs sur un seul serveur.** Sans CDP, une session que personne ne regarde rafraîchit son écran cinq
  fois par seconde par défaut, et une personne qui regarde en reçoit jusqu'à 30 : Chrome ne dessine pas plus vite que
  son écran ne se rafraîchit, et un serveur fait donc tourner plus de navigateurs. Chaque session choisit ses cadences à
  son démarrage ([comment](https://docs.easi.run/#/sessions)).

## Comment il se compare

<!-- compare:start -->

| | **easi.run** | Browserbase | Browserless | KasmVNC |
|---|:---:|:---:|:---:|:---:|
| Tourne sur votre propre serveur | ✅ | – | ✅ | ✅ |
| Pas de frais d’utilisation | ✅ | – | – | ✅ |
| Navigateurs simultanés sans limite de forfait | ✅ | – | – | ✅ |
| Durée de session sans limite de forfait | ✅ | – | – | ✅ |
| Vous prenez la main, l’agent attend | ✅ | – | ✅ | – |
| Votre agent vous appelle, et vous êtes prévenu | ✅ | – | ✅ | – |
| Votre propre écran de prise de contrôle | ✅ | – | – | – |
| Une API que vos agents peuvent appeler | ✅ | ✅ | ✅ | – |
| Un serveur MCP pour vos agents | ✅ | ✅ | ✅ | – |
| Votre saisie masquée dans ce que lit l’agent | ✅ | – | – | – |
| Coffres de session chiffrés que seul votre mot de passe déverrouille | ✅ | – | – | – |
| Réseau privé inaccessible | ✅ | – | – | – |
| Furtivité intégrée | ✅ | ✅ | ✅ | – |
| Son en direct | ✅ | – | – | – |
| Glissez un fichier directement sur la page | ✅ | – | – | – |
| Votre propre sélecteur de fichiers pour les envois | ✅ | – | – | – |
| Les téléchargements arrivent sur votre ordinateur | ✅ | – | – | – |
| Copier-coller dans les deux sens | ✅ | – | ✅ | ✅ |
| Enregistrer la session | ✅ | ✅ | ✅ | – |
| Chronologie des actions de l’agent, avec replay | ✅ | ✅ | – | – |
| Votre propre Claude Code ou Codex à côté du navigateur en direct | ✅ | – | – | – |
| Désactiver saisie, presse-papiers, fichiers ou son par session | ✅ | – | – | ✅ |
| Votre propre proxy par session, calé sur sa localisation | ✅ | – | – | – |
| Un seul port HTTPS suffit, sans TURN | ✅ | – | – | ✅ |
| Open source et auditable | ✅ | – | – | ✅ |

✅ l'a · – ne l'a pas, en partie, absent de leur documentation, ou sans objet. La
[comparaison complète](https://easi.run/fr/compare/) couvre 19 alternatives, avec [les sources et les notes](../comparison.md) (octobre à novembre 2026).

<!-- compare:end -->

## Démarrage rapide

### Prérequis

| | Minimum | Confortable |
|---|---|---|
| Serveur | N'importe quelle machine Linux x86-64 avec Docker : un VPS de n'importe quel cloud (Hetzner, DigitalOcean, AWS EC2 x86…) ou votre propre serveur | |
| Logiciels | Docker Engine 28+ (rootful, lancé par docker.service) avec Compose et Buildx, systemd, git, curl, flock, iptables, ss, awk, stat, df, timeout et realpath | |
| Compte | Un utilisateur non root dans le groupe docker (`sudo usermod -aG docker $USER`, puis reconnectez-vous) ; pas besoin de sudo : l'installateur fait ses quelques changements en root via un conteneur Docker privilégié de courte durée, que Docker doit autoriser | |
| CPU | 2 cœurs | 4+ cœurs |
| Mémoire | 4 Go (une session de navigateur à la fois) | 8 Go+ (2 sessions simultanées avec 8 Go, 4 avec 16 Go) |
| Disque | 10 Go libres (les images), plus ce que prennent les relectures : jusqu’à 10 % du disque, réglable dans Réglages | |
| GPU | aucun | |

Chaque session de navigateur tourne avec ses propres limites : 2 CPU et, pour Chrome, 2 Gio de mémoire ou ce que la mémoire de votre serveur laisse à chaque session, jusqu'à 8 Gio, plus un display,
un proxy et un agent à côté (1152 Mio ensemble) ; un chat ouvert en ajoute jusqu'à 2 Gio, et son proxy 128 Mio. L'installateur lance
autant de sessions simultanées que la mémoire de votre serveur le permet, de 1 à 16, et son résumé indique combien, et la mémoire que reçoit chaque navigateur ;
chacune démarre quand vous ou un agent en demandez une. Pour changer cela, mettez `BROWSER_CPUS`, `BROWSER_MEMORY_MIB`, `CHAT_MEMORY_MIB`
ou `ADMIN_MAX_SESSIONS` dans `~/easi.run/.env`, puis relancez `bash install.sh`
([Configuration](https://docs.easi.run/fr/#/configuration)).

### 1. Installez

Demandez à votre agent de code (Claude Code, Codex ou un autre) sur votre serveur :

```text
Read https://easi.run/install.md and install easi.run on this machine.
```

Ou lancez-le vous-même :

```sh
curl -fsSLO https://easi.run/install.sh && less install.sh && bash install.sh
```

Il vérifie le serveur, met en place la règle de pare-feu qui tient les pages à l'écart des services du serveur
lui-même, règle le TCP du serveur pour les spectateurs lointains (fq et BBR, quand le noyau a BBR), démarre easi.run et
l'ajoute à Claude Code quand Claude Code est installé. Il n'a pas besoin de sudo : la règle de pare-feu et les réglages
TCP sont faits en root via un conteneur privilégié de courte durée de l'image Debian, récupérée par son digest, dont le
`nsenter` exécute les `iptables`, `systemctl` et `sysctl` du serveur lui-même. Son résumé vous dit ce qu'il a fait, et
où créer le mot de passe de l'admin. Rien n'est compilé sur votre serveur : l'installateur récupère les images que la
CI d'easi.run a construites et publiées, chacune vérifiée contre le digest que l'installateur indique, et ajoute Google
Chrome à l'image du navigateur depuis le dépôt signé de Google (les conditions de Google ne laissent personne d'autre
distribuer Chrome). Le premier lancement télécharge environ 550 Mo et prend une à deux minutes sur 2 cœurs avec une
connexion rapide.

### 2. Ouvrez l'admin

- **Sur le serveur :** `https://localhost:9443`.
- **Depuis votre ordinateur :** utilisez la commande avec laquelle vous vous connectez déjà au serveur, en ajoutant
  `-N -L 9443:127.0.0.1:9443`, et laissez-la tourner ; puis ouvrez `https://localhost:9443`. Par exemple :

  ```sh
  ssh -N -L 9443:127.0.0.1:9443 you@your-server
  ```

  Le résumé de l'installateur affiche cette ligne, complétée avec votre identifiant quand il peut le deviner.
- **VS Code ou Cursor en Remote-SSH** redirigent le port pour vous : ouvrez le lien depuis leur terminal, ou ajoutez le
  port 9443 dans leur vue Ports ; dans les deux cas, le port local doit aussi être 9443.

Le certificat est celui du serveur lui-même, donc le navigateur vous avertit : l'installateur en garde une copie dans
`~/.config/easi-run/tls-cert.pem`, et l'admin journalise son empreinte (`docker compose logs admin | grep fingerprint`,
dans `~/easi.run`) pour que vous la compariez.

### 3. Créez votre mot de passe

Ouvrez `https://localhost:9443` (depuis votre ordinateur, par le tunnel SSH de l'étape 2) juste après l'installation :
tant qu'aucun mot de passe n'est défini, le premier écran de l'admin en demande un. Choisissez-le, de 12 caractères ou
plus ; vous êtes connecté aussitôt.

- L'admin ne garde que son hachage Argon2id. Les mauvais mots de passe et les mauvais codes de deuxième étape comptent
  ensemble : le cinquième déclenche une attente de 2 secondes avant la tentative suivante, chacun de plus la double,
  jusqu'à 256 secondes, et une connexion réussie remet le compteur à zéro.

Ensuite, l'admin propose une deuxième étape à la connexion. Elle est facultative, et nous la conseillons : avec elle,
votre mot de passe seul n'ouvre rien.

- **Une application d'authentification**, dans tous les navigateurs : scannez le QR code avec n'importe quelle
  application qui affiche des codes à 6 chiffres, puis tapez le code qu'elle affiche. Chaque code sert une seule fois.
- **Une passkey**, là où votre navigateur en propose une : elle vous connecte d'elle-même, avec votre empreinte, votre
  visage ou le code PIN de l'appareil. Chrome n'en propose aucune sur un site dont il ne reconnaît pas le certificat,
  comme celui du serveur via le tunnel ; la page le signale alors, et l'application fonctionne là.
- Puis gardez les dix **codes de récupération** qu'elle affiche une seule fois : si vous perdez votre téléphone ou
  votre passkey, connectez-vous avec votre mot de passe et l'un d'eux ; chacun sert une fois.

Activez, désactivez ou remplacez l'une ou l'autre plus tard sous **Sécurité**. Téléphone ou passkey perdus, et codes de
récupération aussi ? Lancez `docker exec easi-run-admin-1 admin reset-second-step` sur le serveur, et le mot de passe
seul vous connecte de nouveau.

Dès lors, connectez-vous, démarrez une session, et prenez la main depuis sa barre quand vous voulez.

### Mettre à jour

```sh
curl -fsSLO https://easi.run/install.sh && bash install.sh --update
```

Il fait passer easi.run à la version qu'indique l'installateur le plus récent, et supprime les images de la précédente ;
les sessions en cours à ce moment peuvent s'arrêter.

### Désinstaller

```sh
bash ~/easi.run/install.sh --uninstall
```

Après votre confirmation, il supprime les conteneurs, volumes et images d'easi.run, sa règle de pare-feu et le drop-in
de docker.service qui la met en place, et ses réglages TCP, en rétablissant les valeurs qu'ils remplaçaient (sauf si une
autre installation d'easi.run sur le serveur en a encore besoin), ses propres fichiers dans `~/.config/easi-run` (le
dossier aussi, quand il ne contient rien d'autre), et le serveur `easi` de Claude Code quand c'est celui de cette
installation. Il garde le checkout, `~/easi.run`, le cache de build de Docker et l'image Debian dans laquelle ses étapes
root ont tourné, et indique comment les supprimer.

### Accédez à l'admin de partout

Sans tunnel SSH, vous pouvez placer l'un de ces services devant l'admin, chacun avec votre propre compte. Exposer
l'admin au-delà du serveur est votre choix. Dans les deux cas, réglez `ADMIN_ORIGIN` sur l'adresse que vous ouvrirez
([Exploitation](https://docs.easi.run/fr/#/operations) donne les étapes) :

- **Tailscale :** `sudo tailscale serve --bg https+insecure://localhost:9443` le sert à
  `https://<machine>.<tailnet>.ts.net`, pour votre tailnet uniquement ; l'admin reste sur le `127.0.0.1` du serveur.
- **Cloudflare Tunnel avec Cloudflare Access :** `cloudflared` l'amène à un nom de votre domaine, et Access vérifie qui
  vous êtes avant qu'une requête atteigne la page de connexion de l'admin.

Ce qui le protège alors : qui peut joindre l'adresse (les appareils de votre tailnet, ou votre politique Access), puis la
connexion à l'admin : votre mot de passe et, si vous l'avez activée, la deuxième étape, ou une passkey.

## Connectez votre agent

Chaque session que lance votre agent vient avec une `watch_url` : ouvrez-la pour suivre en direct et prendre la main.

### Agent sur le même serveur

Quand le résumé de l'installateur indique que MCP est prêt, easi.run est dans Claude Code et Codex (chacun installé pour
le compte qui a lancé l'installateur) : ouvrez une nouvelle session et demandez-lui de naviguer. Pour un autre compte,
ou tout client MCP qui lance une commande :

```sh
codex mcp add easi -- docker exec -i easi-run-admin-1 admin mcp
```

### Agent sur votre ordinateur, serveur ailleurs

La même commande, transportée par SSH (connectez-vous avec votre clé SSH) : aucun jeton, port ou certificat à
configurer.

```sh
claude mcp add --scope user easi -- ssh -T you@your-server docker exec -i easi-run-admin-1 admin mcp
codex mcp add easi -- ssh -T you@your-server docker exec -i easi-run-admin-1 admin mcp
```

Remplacez `you@your-server` par l'identifiant que vous utilisez déjà pour le serveur. Gardez ouvert le tunnel SSH de
l'étape 2 pour suivre les sessions dans votre navigateur.

### Agents qui parlent HTTP

Créez un jeton sur la page **Agents** de l'admin, et utilisez MCP sur `/mcp` ou les mêmes outils sous `/api/agent/`
([guide des agents](https://docs.easi.run/fr/#/agents)).

### Playwright, Puppeteer ou Selenium via CDP

Démarrez une session avec **CDP pour Playwright, Puppeteer et Selenium** activé : sa barre affiche le port (`CDP :9222` ; un clic
copie `http://127.0.0.1:9222`), sur l’interface de bouclage du serveur. Connectez-vous au navigateur déjà ouvert :

```js
const browser = await chromium.connectOverCDP('http://127.0.0.1:9222');
const page = browser.contexts()[0].pages()[0];
```

Pour Puppeteer, utilisez `puppeteer.connect({ browserURL: 'http://127.0.0.1:9222' })` ; pour Selenium, définissez
`debuggerAddress` sur `127.0.0.1:9222` dans les options Chrome. Depuis votre ordinateur, transférez d’abord le port via SSH :
`ssh -N -L 9222:127.0.0.1:9222 you@your-server`. Tout ce qui s’y connecte contrôle l’ensemble du navigateur et peut lire
ce qu’il contient, y compris ce que vous y tapez, et toute personne sur le serveur peut s’y connecter : activez cette
option pour les sessions que vous pilotez par script.

### Vos connexions pour l'agent

Démarrez une session **Persistante**, connectez-vous à vos sites dedans, et arrêtez-la : elle garde, chiffrées, les
connexions qu'un site conserve quand Chrome se ferme, et les restaure à sa reprise. Autorisez le jeton de l'agent (ou les
clients MCP locaux) sur cette session enregistrée ; l'agent la trouve alors avec `list_saved_sessions` et la reprend avec
le `resume` de `start_session`.

## Performances

Face à KasmVNC sur le même hôte et avec le même budget CPU, médianes des exécutions headless (2026-10-21, via le
WebSocket, sessions démarrées à 60 images par seconde) :

| | easi.run | KasmVNC |
|---|---|---|
| Défilement fluide | **55 fps**, 1,8 Mbit/s | 24 fps, 12,4 Mbit/s |
| Animation plein mouvement | **38 fps**, 2,0 Mbit/s | 24 fps, 25,4 Mbit/s |
| Vidéo 1080p | **36 fps**, 2,1 Mbit/s | 24 fps, 18,1 Mbit/s |
| Texte qui défile | **1,9 Mbit/s**, SSIM 0,990 | 16,4 Mbit/s, SSIM 0,977 |
| Frappe, de la touche à l'image dessinée | **28 ms** | 69 ms |
| Page immobile | aucun trafic média | aucun trafic média |

Chaque mesure, la méthode et les résultats bruts sont dans [le benchmark](../benchmark.md).

## Comment ça marche

```mermaid
flowchart LR
    person(["Votre navigateur"])
    internet(("Internet"))
    subgraph session["Une session par navigateur"]
        agent["agent<br/>Cua Driver"]
        browser["browser<br/>Google Chrome"]
        display["display<br/>compositeur Rust"]
        proxy["proxy"]
    end
    admin["admin<br/>HTTPS, et UDP pour les médias"]
    controller["controller"]
    docker[("Docker")]
    browser -- Wayland --> display
    agent -- saisie --> display
    browser -- socket Unix --> proxy --> internet
    display -- tuiles, vidéo, son --> admin
    admin <-- HTTPS et WebSocket, WebTransport sur UDP --> person
    admin --> controller --> docker
```

Un petit compositeur écrit en Rust (`display`) dessine les fenêtres de Chrome dans sa propre mémoire. Le contenu
immobile voyage en tuiles sans perte ; le mouvement reste sans perte tant que c'est peu coûteux, et sinon passe en vidéo
AV1 qui redevient parfaite au pixel près dès que le mouvement s'arrête ; le son de la page voyage en Opus, par un seul
port HTTPS, et via UDP (WebTransport) là où votre réseau le laisse passer, ce qui garde le flux fluide sur les réseaux
avec pertes. Seul celui qui a la main peut taper et cliquer.

- [Modèle de sécurité](../security.md) : chaque frontière, et le test qui la prouve
- [Architecture](../architecture.md) : l'organisation du dépôt, et où vit chaque partie du code, en suivant une image
  et une frappe de touche
- [Conception](../design.md) et [topologie](../topology.md) : le raisonnement, les conteneurs, leurs limites

Ces documents sont en anglais.

## Contribuer

Les issues et pull requests sont les bienvenues. [`CONTRIBUTING.md`](../../CONTRIBUTING.md) couvre la compilation, les
tests et la revue, et `scripts/dev/run.sh scripts/check.sh` lance les vérifications dont un changement a besoin dans la
même image que la CI. Merci de signaler les problèmes de sécurité en privé, comme le décrit
[`SECURITY.md`](../../SECURITY.md).

## Licence

easi.run est un logiciel libre sous la [GNU Affero General Public License, version 3 uniquement](../../LICENSE).
Utilisez-le, modifiez-le et partagez-le ; si vous proposez une version modifiée à d'autres personnes via un réseau,
proposez-leur aussi son code source. Chaque dépendance garde sa propre licence, listées dans
[`docs/licenses.md`](../licenses.md). Les images publiées n'encodent la vidéo qu'en AV1, libre de redevances ; un
encodeur H.264 est une option de build (`--build-arg DISPLAY_FEATURES=h264`). Elles sont publiées sous
`ghcr.io/julianosig/easi.run-<role>`, chacune taguée et étiquetée avec le commit de ce dépôt à partir duquel elle a été
construite, qui est son code source ; l'image du navigateur ne contient pas Google Chrome, que chaque installation
ajoute elle-même. Chacune contient, dans `/usr/share/doc/easi.run`, cette licence, l'emplacement de son code source, et
les textes de licence et de notice de ce qu'elle embarque.

Le pilote de l’agent est le [Cua Driver](https://github.com/trycua/cua) (MIT), compilé à partir des sources de sa
version officielle à un commit fixé, avec quatre modifications :
[`scripts/patches/cua-driver-occlusion.patch`](../../scripts/patches/cua-driver-occlusion.patch), qui lit une page dense
environ quinze fois plus vite que la version officielle (sa première partie, telle qu’un agent la demande ; la page
entière, six à dix fois), élément par élément à l’identique ([benchmark](../benchmark.md#agent-page-reads)), et
[`scripts/patches/cua-driver-active-tab.patch`](../../scripts/patches/cua-driver-active-tab.patch), qui désigne l’onglet
sélectionné d’une fenêtre à partir de la barre d’onglets du navigateur lui-même quand les titres des onglets ne le
permettent pas, dans une fenêtre reconnue sans eux, là où la version officielle n’en désigne aucun, et
[`scripts/patches/cua-driver-editable-value.patch`](../../scripts/patches/cua-driver-editable-value.patch), qui montre
dans une lecture de la fenêtre ce que contient un champ de texte étiqueté d’une page (ce qu’un agent y a saisi), là où
la version officielle ne montre rien, et jamais le texte d’un champ de mot de passe.
La quatrième, [`scripts/patches/cua-driver-deep-replies.patch`](../../scripts/patches/cua-driver-deep-replies.patch) (de
trycua/cua#8340, dans la version officielle depuis la 0.72.0), lit aussitôt et en entier une page imbriquée sur environ
63 à 150 niveaux, là où la version officielle attend 20 secondes pour n’en obtenir qu’une partie.
Il est compilé une fois pour chaque
version, commit et ensemble de patchs, et publié sous le nom `ghcr.io/julianosig/easi.run-driver`, qui porte ces patchs
à côté du binaire ; le build de l’image de l’agent refuse un pilote compilé selon une autre recette, et `--build-arg
CUA_DRIVER=driver` le compile dans le build même.

<div align="center">

**Si easi.run épargne un mal de tête à vos agents, une ⭐ aide d'autres personnes à le trouver.**

</div>
