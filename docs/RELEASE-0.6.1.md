<p align="center"><img src="../assets/icon-256.png" width="96" alt="Logo AmbraMusic"></p>

# AmbraMusic 0.6.1 — Meno brani in errore

Corregge i brani che davano errore o venivano saltati come «non disponibili».

## Installazione

| Artefatto | Contenuto |
| :--- | :--- |
| `AmbraMusic-Setup-0.6.1-x64.exe` | Installer per utente; aggiorna la versione installata conservando i file aggiunti. |
| `AmbraMusic-0.6.1-portable-x64.zip` | Versione portabile: estrai la cartella e avvia `AmbraMusic.exe`. |
| `SHA256SUMS.txt` | Hash SHA-256 dei pacchetti. |

Requisiti: Windows 10 aggiornato o Windows 11 x64, .NET Framework 4.8 per l’installer e WebView2 Runtime per l’accesso Google. Pacchetti senza firma Authenticode.

## Modifiche

| Area | Intervento |
| :--- | :--- |
| Riproduzione | Dall’11 dicembre YouTube rifiuta spesso il client VISIONOS («Precondition check failed»). Ora AmbraMusic riprova con VISIONOS 1.02 prima di passare al motore di riserva. |
| Diagnostica | Nuovo file `ambramusic.log` nella cartella dei dati, con il motivo per cui un brano non parte. Cookie e dati di accesso non ci finiscono mai. |

Dettagli in [CHANGELOG.md](../CHANGELOG.md).
