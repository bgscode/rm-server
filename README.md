# RM Server

RM Server aapki SQL query ko web API bana deta hai. Koi bhi app ek link kholkar kisi bhi store ke database se data le sakti hai. Har request ka record rehta hai, isliye kuch fail ho to wajah turant dikhti hai.

**Download:** [Windows aur Mac ke naye installer](https://github.com/bgscode/rm-server/releases/latest)

- [Install karna](#install-karna)
- [Pehli baar setup](#pehli-baar-setup)
- [App kholna aur sign in](#app-kholna-aur-sign-in)
- [Nayi API banana](#nayi-api-banana)
- [API ko call karna](#api-ko-call-karna)
- [Error aaye to](#error-aaye-to)
- [API keys](#api-keys)
- [Alerts aur store ki checking](#alerts-aur-store-ki-checking)
- [Har page kya karta hai](#har-page-kya-karta-hai)
- [Update](#update)
- [Backup aur naya PC](#backup-aur-naya-pc)
- [Settings](#settings)
- [Aam dikkatein](#aam-dikkatein)
- [Naya version nikalna](#naya-version-nikalna)

## Install karna

### Windows

Windows 10 ya 11 (64-bit) chahiye.

1. [Releases](https://github.com/bgscode/rm-server/releases/latest) kholein aur `RM-Server-…-Setup.exe` download karein.
2. File kholein. Windows "Windows protected your PC" dikhaye to **More info**, phir **Run anyway** dabayein. Installer par paid signature nahi hai, isliye ye aata hai.
3. Install poora karein. App khud chalu ho jayegi aur ghadi ke paas (tray mein) icon dikhega.

**Purana version laga hai?** Use uninstall na karein, naya installer usi ke upar chala dein. Purani app khud hat jati hai, APIs aur keys bani rehti hain.

### Mac

1. `RM-Server-…-Mac.dmg` download karein. Yahi ek file M1 aur Intel dono Mac par chalti hai.
2. File kholkar **RM Server** ko **Applications** mein daalein aur kholein.
3. Mac rok de to **System Settings**, phir **Privacy & Security** mein neeche **Open Anyway** dabayein.

App **Applications** folder mein honi chahiye, warna auto-update nahi chalta. Update ke baad Mac kabhi network ya app badalne ki ijazat dobara maange to **Allow** dabayein.

## Pehli baar setup

Naye PC par app ek baar ye poochti hai:

| Khana | Kya daalein |
|---|---|
| API key | Wahi key jo aapki apps bhejti hain. Isi se admin mein sign in bhi hota hai. Bilkul nayi shuruaat ho to **New API key** dabayein aur key sambhal kar rakhein |
| Yonolight key | Isse stores ki list aur unke database ki details aati hain |
| Yonolight address | Pehle se bhara hota hai, waisa hi rehne dein |
| Port | 5000 rehne dein, jab tak koi aur program ise use na kar raha ho |

Doosre PC ki `.env` file ho to **Use a settings file (.env)** se sab ek saath bhar jata hai. Us file mein keys hoti hain, isliye use WhatsApp group ya public jagah par na daalein.

## App kholna aur sign in

Tray icon par right click karke **Open RM Server** chunein, ya browser mein http://localhost:5000/admin/ kholein. Setup mein di hui API key daalein. Naam likhna zaroori nahi, par likhenge to history mein dikhega ki kisne kya badla. Sign in 24 ghante rehta hai.

5 baar galat key daalne par 30 minute ke liye sign in band ho jata hai.

## Nayi API banana

1. **APIs** page par **New API** dabayein.
2. **Name** likhein, jaise `item-price`. Isi naam se link banega.
3. **SQL** likhein. Jo value bahar se aani hai uske aage `@` lagayein:

   ```sql
   SELECT ITM_CODE, ITM_NAME
   FROM ITEM
   WHERE ITM_CODE = @code
   ```

4. App batayegi ki `@code` list mein nahi hai. **Add code** dabayein.
5. **Test** mein store ka code aur value daalein, phir **Run test**. Data ya error wahin dikhega. SQL ki galat line laal ho jati hai.
6. Sahi ho to **Create API** dabayein.

API setup wali key se chalti hai. Kisi ko alag key deni ho to **API keys** page par banayein, dekhein [API keys](#api-keys).

SQL data badalne wali ho (UPDATE, DELETE, INSERT) to test se pehle app poochti hai, kyunki woh asli database par chalti hai.

### Parameter ki settings

| Setting | Matlab |
|---|---|
| Type | Store, fiscal year, text, number, date, date and time, yes / no |
| Other names | Isi value ke doosre naam, jaise `barcode, itemCode` |
| If not sent | Value na aaye to kya maana jaye |
| Required | Na bhejne par error aaye |
| Match part | Text ka hissa bhi match ho (SQL `LIKE`) |

**If not sent** mein ye likhne par value roz khud badalti hai:

| Likhein | Milega |
|---|---|
| `__TODAY__` | Aaj ki date |
| `__YESTERDAY__` | Kal ki date |
| `__MONTH_START__` | Is mahine ki 1 tareekh |
| `__YEAR__` | Is saal ka number |
| `__FY_START__` | Is financial year ki 1 April |
| `__FY_CODE__` | Financial year ka code, jaise `26` |

### Ek API kai stores par

Normal API ek hi store par chalti hai, jiska naam call mein aata hai. Ek hi call mein kai stores ka data chahiye to API ke page par **Runs on** mein **Several stores** chunein. List khulegi, usme search, financial year aur group se chhaantein aur store chun lein. **Select all** se saare dikh rahe stores ek saath chun jaate hain.

- **Test** mein bhi store nahi daalna padta: **Run test** saare chune hue stores par chalta hai. Sirf kuch par dekhna ho to **Only some** se chun lein.
- Call mein `store` bhejne ki zaroorat nahi. Sirf kuch stores chahiye to `store=BV2,ME` bhejein. Wo stores API ki chuni hui list mein hone chahiye.
- Koi store band ho to baaki ka data phir bhi aata hai. Band hone ke baad pehli call mein 30 second tak lag sakte hain, uske baad uska error turant aata hai aur app use peeche se dobara try karti rehti hai.
- Aisi API sirf data padh sakti hai (SELECT). Data badalne wali SQL ek hi store par chalti hai.
- Naya store khulne par use list mein khud jodna padta hai. Har store chahiye to **All stores** chunein: naya store Yonolight mein aane ke 1 minute ke andar apne aap jud jata hai, aur hata hua store nikal jata hai. Kisi purane saal ke liye call mein `fy=2024-25` bhejein.

### Folders

Upar wale folder icon se naya folder banta hai. API ya folder ko pakad kar (drag) kisi folder par chhodein to wo uske andar chala jata hai. List ki khaali jagah par chhodein to sab folders se bahar aa jata hai. Isse API ka link nahi badalta.

### Speed

Ye API ke **Settings** tab mein hai.

- **Keep answer for:** wahi request itne second ke andar dobara aaye to SQL nahi chalta, pichla jawab mil jata hai. Live stock ya bill jaisi API mein ise 0 rakhein.
- **Time limit:** query isse zyada chale to rok di jati hai.

### Bada data

Iske liye kuch set nahi karna padta. 1 MB se bada data memory ki jagah server PC ki disk par temporary file mein jama hota hai, phir chhote tukdon mein bheja jata hai aur file apne aap mit jati hai. Disk par 2 GB hamesha khaali chhodi jati hai. Data bhejna query poori hone ke baad shuru hota hai, isliye aadha data kabhi "sahi jawab" bankar nahi aata.

## API ko call karna

```
http://SERVER-KA-IP:5000/api/item-price/?store=RM01&code=1001
```

Har request ke header mein key bhejni hoti hai:

```
curl -H "X-API-Key: YOUR_API_KEY" "http://localhost:5000/api/item-price/?store=RM01&code=1001"
```

- `store` mein store ka code, naam ya ID chalta hai.
- Purane financial year ke liye `fy` bhejein. Na bhejein to Live database use hota hai.
- Date `2026-12-31` ya `31/12/2026` dono tarah chalti hai.
- POST mein yahi values JSON body mein bhej sakte hain.

API ke page par **How to call it** tab mein cURL, JavaScript aur Python ka ready code milta hai.

**Data mila (status 200):**

```json
{ "message": "Data fetch successful", "data": [{ "ITM_CODE": "1001", "ITM_NAME": "Item" }] }
```

**Query chali par data nahi tha (status 404):**

```json
{ "message": "Data not found", "data": [] }
```

**Several stores wali API ka jawab:** `data` mein har store ka apna hissa hota hai.

```json
{
  "message": "Answered by 1 of 2 stores",
  "summary": { "stores": 2, "ok": 1, "failed": 1, "rows": 1 },
  "data": [
    { "store": "BV2", "connection": "BV2 LIVE", "fiscalYear": "Live", "ok": true, "rows": 1, "data": [{ "ITM_CODE": "1001" }] },
    { "store": "ME", "connection": "ME LIVE", "fiscalYear": "Live", "ok": false, "rows": 0, "error": { "code": "STORE_UNREACHABLE", "message": "…" }, "data": [] }
  ]
}
```

Ek bhi store jawab de to status 200 aata hai, isliye har hisse ka `ok` zaroor dekhein. Saare store fail hon to error aata hai, aur sab chalein par data kahin na ho to 404.

## Error aaye to

```json
{
  "success": false,
  "error": "Internal Server Error",
  "code": "SQL_ERROR",
  "message": "SQL error in \"item-price\": Invalid column name 'ITM_PRICE'.",
  "hint": "This column does not exist in this store’s database. …",
  "sql": { "number": 207, "line": 1, "state": 1, "procedure": null },
  "api": "item-price",
  "store": "RM01",
  "durationMs": 7,
  "requestId": "031f69ddb8c3"
}
```

`requestId` ko **Requests** page par search karein. Us request ki bheji hui values, error aur kis kaam mein kitna time laga, sab dikh jayega.

| Status | Code | Matlab | Kya karein |
|---|---|---|---|
| 400 | `PARAM_MISSING` | Zaroori value nahi bheji | `message` mein likhi value bhejein |
| 400 | `PARAM_INVALID` | Value galat type ki hai | Sahi number ya date bhejein |
| 400 | `STORE_NOT_FOUND` | Store list mein nahi mila | Code dekhein. Naya store Yonolight mein aane ke 1 minute ke andar yahan aa jata hai |
| 401 | `API_KEY_MISSING`, `API_KEY_INVALID` | Key nahi bheji ya galat hai | `X-API-Key` header dekhein |
| 403 | `API_NOT_ALLOWED` | Ye key is API ki nahi hai | **API keys** page par key mein ye API jodein, ya sahi key bhejein |
| 403 | `API_KEY_OFF` | Key band ki hui hai | **API keys** page par chalu karein |
| 404 | `API_NOT_FOUND` | Is naam ki API nahi hai | Naam dekhein |
| 404 | `API_DISABLED` | API band ki hui hai | APIs page par **Live** chalu karein |
| 500 | `SQL_ERROR` | SQL Server ne query mana kar di | `message` aur line number dekhkar SQL theek karein |
| 503 | `STORE_UNREACHABLE` | Store ka database nahi mil raha | Store ka server, internet aur VPN dekhein |
| 503 | `STORE_LOGIN_FAILED` | Database ka password ya naam galat | Yonolight mein theek karein, 1 minute ke andar yahan apne aap aa jayega |
| 503 | `STORE_CONNECTION_LOST` | Beech mein connection toota | Dobara bhejein |
| 503 | `SQL_DEADLOCK` | Do queries aapas mein atak gayin | Dobara bhejein |
| 503 | `SERVER_BUSY` | Bahut zyada queries chal rahi hain | Thodi der baad bhejein, slow API dhoondhein |
| 507 | `ANSWER_TOO_LARGE` | Jawab itna bada hai ki server PC ki disk mein jagah nahi bachi | Disk khaali karein, ya kam din, columns ya stores maangein |
| 504 | `QUERY_TIMEOUT` | Query time limit se lambi chali | Kam dinon ka data maangein ya limit badhayein |

## API keys

**Setup wali key:** wahi key jo pehli baar setup mein di thi. Isse admin mein sign in hota hai, aur jis API ki apni koi key nahi hai woh isi se chalti hai. Jis app ya insaan ke paas ye key hai woh admin bhi khol sakta hai. Isliye bahar ke logon ko API ki apni key dein, ye wali nahi.

**Apni keys:** **API keys** page par **New key** dabayein, naam likhein (jaise Billing app) aur jo APIs is key se chalni chahiye unhe tick karein: ek, kai, ya **Select all**. Ek API ki kai keys bhi ban sakti hain, har insaan ya app ki alag. Key sirf ek baar dikhti hai, usi waqt copy karein.

- **Edit** se key ka naam aur uski APIs baad mein bhi badal sakte hain, key wahi rehti hai. Baad mein banayi hui nayi API khud nahi judti.
- Sirf ek API ki key chahiye to us API ke **API keys** tab se bhi ban jati hai.
- Jaise hi API ki pehli key banti hai, setup wali key us API par band ho jati hai. Sirf us API ki apni keys chalti hain.
- Switch se koi ek key turant band ya chalu hoti hai, baaki chalti rehti hain.
- **New key text** se usi key ka naya text banta hai, purana usi waqt band ho jata hai.
- Aakhri key delete karne par setup wali key us API par phir chalne lagti hai.

**Kisne kya badla:** sign in karte waqt apna naam likhein (zaroori nahi). Wahi naam API ki history mein dikhta hai. Naam ka koi password nahi hota, isliye ye sirf yaad rakhne ke liye hai.

## Alerts aur store ki checking

**Alerts** page par:

- **Automatic store checks:** stores chunein aur kitne minute mein check ho. Jo store hamesha band rehta hai use na chunein. Sirf chune hue stores check hote hain aur unhi ka alert aata hai. Store do baar fail hone par hi band maana jata hai. Login galat ho to ghante mein ek hi baar try hota hai, taaki SQL login lock na ho.
- **Kab message aaye:** store band ho (band rahe to har 1 ghante mein yaad dilata hai) ya wapas chalu ho, ya koi API 10 minute mein 5 baar fail ho. Backup fail hone par message hamesha aata hai.
- **Telegram, WhatsApp, Email:** jo chahiye use **Use** se chalu karein. Har ek mein **How to set it up** likha hai. **Save and send a test** se jaanch lein. WhatsApp ke liye Meta ka WhatsApp Business account aur approved template chahiye.

**Raat mein message nahi:** message sirf din mein jate hain, shuru mein 9 AM se 9 PM. Time **Send a message when** mein badal sakte hain. Raat mein jo store band hua aur subah bhi band hai, uska message subah aata hai. Test message kabhi bhi ja sakta hai.

Internet band ho to message ruka rehta hai aur 6 ghante tak dobara bheja jata hai.

**Yonolight mein badlaav:** password, IP, database ya naya store badalne par RM Server 1 minute ke andar khud le leta hai (**System** page par **Check for changes** se 30 second se 10 minute tak badal sakte hain), refresh ya restart nahi karna padta. Chalti hui query poori hoti hai, agli naye details se chalti hai. Yonolight band ho to pichhli list se kaam chalta rehta hai.

## Har page kya karta hai

| Page | Kaam |
|---|---|
| **Overview** | Live requests, kitni fail huin aur kyun, slow APIs, band stores. Graph 1 ghante se 7 din tak ka |
| **APIs** | API banana, badalna, test karna, purana version wapas lana |
| **API keys** | Har app ya insaan ki key, aur wo kaun si APIs chala sakti hai |
| **Requests** | Pichhle 14 din ki har request. Fail hui request laal dikhti hai. Filter aur search. Screen par 300 rows aati hain, CSV mein us din ki saari |
| **Stores** | Kaun sa store **Offline** hai aur kaun sa **Online**, alag-alag. Financial year aur group se chhaantein, **Check** se turant dekhein |
| **Alerts** | Stores ki apne aap checking, Telegram, WhatsApp aur email |
| **System** | Backup, restore, port, setup wali key, limits aur server ka address |

Tray icon ke menu mein **Start**, **Stop**, **Restart**, **Failed requests**, **Open logs folder** aur update ki jaankari hai. Koi store baar baar connect na ho to PC par notification aata hai.

## Update

Version 3.0.0 ke baad Windows aur Mac dono par haath se update nahi karna padta. App khud har 2 minute mein naya version dekhti hai, download karti hai aur usi waqt install kar leti hai, din ho ya raat, window khuli ho ya band. Chalti hui query poori hone di jaati hai, phir server kuch second band rehta hai aur naya version chalu ho jata hai. Window khuli thi to wapas khul jati hai. Sirf bina save kiya SQL ho to app ruk jati hai, taaki woh kho na jaye.

Turant karna ho to tray icon par right click karke **Check for updates** dabayein. Download poora hone par wahin **Install version … now** aa jata hai.

3.0.0 se purane version par ek baar naya installer haath se chalana hoga.

## Backup aur naya PC

- **Roz ka backup:** apne aap banta hai aur data folder ke `backups` mein rehta hai. Pichhle 7 din ke rehte hain, purane khud mit jate hain. PC kharab hone se bachne ke liye **System** page par **Choose folder** se Google Drive ka folder chunein (us PC par Google Drive for desktop laga hona chahiye).
- **Haath se backup:** **System** page par **Download**. Backup mein saari APIs hoti hain. API keys ka sirf hash hota hai, isliye backup se koi key nahi nikal sakta, par load karne par purani API keys phir chalne lagti hain. Setup wali key aur passwords nahi hote.
- **Backup se delete ki hui key** bhi wapas aa jati hai. Load karne ke baad **API keys** page dekh lein.
- **Naye PC par:** app install karein, setup bharein, phir **System** page par **Load a file**. Same naam ki API badal jati hai, baaki waisi hi rehti hain.
- **Galti se API delete ya kharab ho gayi:** **System** page par **Changed and deleted APIs** mein **Bring back** dabayein. Har API ke pichhle 3 version rehte hain, kisne badla uske naam ke saath.

## Settings

Sab kuch `%APPDATA%\RM Server` folder mein rehta hai (Mac par `~/Library/Application Support/RM Server`). Update ise nahi chhedta.

| File | Kya hai |
|---|---|
| `.env` | Keys aur limits. **Kisi ko na bhejein** |
| `apis.json` | Aapki APIs |
| `options.json` | API keys (hash), alerts ki settings. **Kisi ko na bhejein** |
| `backups` | Roz ke backup |
| `logs` | Requests aur server ka record |

Port, keys aur limits **System** page ke **Settings** mein badalti hain. Save karne par server kuch second ke liye restart hota hai. Neeche wale naam `.env` file ke hain.

| Naam | Default | Matlab |
|---|---|---|
| `PORT` | 5000 | Server ka port |
| `MAX_CONCURRENT_QUERIES` | 80 | Ek saath kitni queries chalein |
| `MAX_QUERIES_PER_STORE` | 20 | Ek store par ek saath kitni |
| `DB_REQUEST_TIMEOUT_MS` | 60000 | Query ki time limit (1000 = 1 second) |
| `CACHE_MAX_MB` | 64 | Jawab yaad rakhne ki memory |
| `LOG_RETENTION_DAYS` | 14 | Kitne din ka record rahe |
| `YONOLIGHT_CHECK_SECONDS` | 60 | Yonolight mein badlaav kitne second mein dekhein (30 se 600) |

## Aam dikkatein

**Doosre PC se link nahi khul raha.** `localhost` ki jagah server PC ka IP likhein (**System** page par likha hai). Phir bhi na khule to us PC ke Windows Firewall mein port 5000 allow karein. Router se ise seedha internet par na kholein.

**"Port 5000 is not free" likha aa raha hai.** Koi aur program wahi port use kar raha hai. Use band karein, ya `.env` mein `PORT` badlein (phir har app ko naya port dena hoga). Mac par aksar AirPlay Receiver hota hai. Port khaali hote hi server khud chalu ho jata hai.

**Server chalu nahi ho raha.** Tray icon ke menu se **Open logs folder** kholkar sabse nayi `server` file dekhein. `could not start` ke aage wajah likhi hoti hai.

**Saare stores ek saath check karne hain.** Developer wale folder mein `cargo run --release -p rm-core -- check <data folder> <.env file>` chalayein. Har store ka OK ya fail hone ki wajah aa jati hai.

**Ek hi store fail ho raha hai.** **Stores** page par us store ka **Check again** dabayein. Store wapas aane par connection khud ban jata hai, restart nahi karna padta.

**Setup wali API key bhool gaye.** Server PC par `%APPDATA%\RM Server\.env` mein `RM_API_KEY` dekhein.

**API ki key kho gayi.** **API keys** page par **New key text** dabayein aur nayi key app mein daalein.

## Naya version nikalna

Code badal kar commit karne ke baad code wale folder mein ek command chalayein:

```
scripts/release.sh 3.0.1
```

`3.0.1` ki jagah naya number likhein. Ye use GitHub par bhejta hai. Baaki kaam GitHub khud karta hai:

1. Windows aur Mac ke installer banata hai.
2. Asli Windows aur Mac computer par update karke dekhta hai ki app chalti hai aur keys bachi rehti hain.
3. Sab sahi ho to [Releases](https://github.com/bgscode/rm-server/releases) par daal deta hai. Kuch fail ho to kuch publish nahi hota.

Kaam **Actions** tab mein dikhta hai. Publish hone ke baad sab computer khud update ho jate hain.

**Pehli release se pehle ek baar:** GitHub par repo ke **Settings**, **Secrets and variables**, **Actions** mein `TAURI_SIGNING_PRIVATE_KEY` naam se signing key daalein. Installed apps sirf isi key se sign kiya hua update leti hain. Key kho gayi to har PC par naya installer haath se chalana padega, isliye uski ek copy surakshit jagah rakhein.

Version kharab nikle to purana code naye, bade version number se dobara release karein.

## Developer ke liye

App Rust aur Tauri mein bani hai. [Rust](https://rustup.rs) chahiye, aur installer banane ke liye Node.js. `.env.example` ko `.env` naam se copy karke keys bharein.

| Folder | Kya hai |
|---|---|
| `core` | Server: APIs, stores, SQL, record |
| `app` | Tray icon, window, setup, auto-update |
| `ui` | Admin ke pages |
| `scripts` | Release aur update ke tests |

| Command | Kaam |
|---|---|
| `cargo run -p rm-core -- data .env` | Sirf server |
| `cargo run -p rm-server-app` | Poori tray app |
| `cargo test --workspace` | Tests |
| `npx @tauri-apps/cli@2 build` | Installer, usi system ka jis par chalayein. `TAURI_SIGNING_PRIVATE_KEY` set hona chahiye |
