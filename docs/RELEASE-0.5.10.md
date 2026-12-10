<p align="center"><img src="../assets/icon-256.png" width="96" alt="Logo AmbraMusic"></p>

# AmbraMusic 0.5.10 — Riproduzione più solida e motore aggiornato

Motore YouTube aggiornato a dicembre 2026 e molte correzioni: i brani non si interrompono più su alcune reti, la coda non si ferma al primo brano non disponibile e le playlist lunghe si ascoltano per intero.

## Installazione

| Artefatto | Contenuto |
| :--- | :--- |
| `AmbraMusic-Setup-0.5.10-x64.exe` | Installer per utente; aggiorna la versione installata conservando i file aggiunti. |
| `AmbraMusic-0.5.10-portable-x64.zip` | Versione portabile: estrai la cartella e avvia `AmbraMusic.exe`. |
| `SHA256SUMS.txt` | Hash SHA-256 dei pacchetti. |

Requisiti: Windows 10 aggiornato o Windows 11 x64, .NET Framework 4.8 per l’installer e WebView2 Runtime per l’accesso Google. Pacchetti senza firma Authenticode.

## Modifiche

| Area | Intervento |
| :--- | :--- |
| Riproduzione | Controllo dell’intero file prima dell’avvio e passaggio automatico all’audio HLS quando il file è tronco. |
| Riproduzione | Ripresa dallo stesso punto dopo un’interruzione; Riproduci funziona anche dopo un errore o a coda finita. |
| Coda | I brani non disponibili si saltano; le playlist oltre i 100 brani si completano mentre ascolti. |
| Account | Un errore temporaneo di YouTube non cancella l’accesso salvato; dopo la disconnessione non restano pagine dell’account. |
| Navigazione | Indietro dalle Impostazioni, «Carica altri brani» dopo un errore e cuori sempre aggiornati. |
| Dati | Preferenze e preferiti protetti dalle scritture interrotte; copertine danneggiate riscaricate. |
| Interfaccia | Slint 1.19.1, barra del tempo che salta al rilascio, durate oltre l’ora, saluto all’ora giusta. |

Dettagli in [CHANGELOG.md](../CHANGELOG.md) e [VERIFICA.md](../VERIFICA.md).
