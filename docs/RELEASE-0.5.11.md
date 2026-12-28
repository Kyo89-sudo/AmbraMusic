<p align="center"><img src="../assets/icon-256.png" width="96" alt="Logo AmbraMusic"></p>

# AmbraMusic 0.5.11 — Niente più audio a scatti

Correzione dell’audio che a volte andava a scatti, soprattutto aprendo pagine con molte copertine o all’inizio di un brano.

## Installazione

| Artefatto | Contenuto |
| :--- | :--- |
| `AmbraMusic-Setup-0.5.11-x64.exe` | Installer per utente; aggiorna la versione installata conservando i file aggiunti. |
| `AmbraMusic-0.5.11-portable-x64.zip` | Versione portabile: estrai la cartella e avvia `AmbraMusic.exe`. |
| `SHA256SUMS.txt` | Hash SHA-256 dei pacchetti. |

Requisiti: Windows 10 aggiornato o Windows 11 x64, .NET Framework 4.8 per l’installer e WebView2 Runtime per l’accesso Google. Pacchetti senza firma Authenticode.

## Modifiche

| Area | Intervento |
| :--- | :--- |
| Riproduzione | Le copertine si elaborano fuori dai thread che portano l’audio: con 24 copertine il flusso si fermava fino a 355 ms, ora una trentina. |
| Riproduzione | Più audio di riserva per il dispositivo e ripartenza con 1 s di audio pronto dopo un’interruzione. |

Dettagli in [CHANGELOG.md](../CHANGELOG.md).
