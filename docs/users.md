# Users, profiles and sign-in

People sign in with an account of their own: with a password that the server checks, or with Microsoft Entra ID. The audit
trail and the version history then name who changed something. Access tokens stay for programs.

A server without users works as before: with `RDT_TOKEN`, or without any sign-in when it only listens on its own computer.

## The first admin

Open **Users** while you are signed in with `RDT_TOKEN`, and choose **New user**. Or do it on the server itself:

```powershell
rdt user admin anna
```

Both show a password once. It is good for 7 days and for the first sign-in, which asks for a new one. The same command lets
an admin in again who lost the password or the phone: it sets a new first password, removes the authenticator app, gives
back the profile Admin and ends all sessions of that user. After too many wrong passwords, wait up to 15 minutes first. Add
`--env-file <file>` when the server gets its settings from a file.

From the first user on who can manage users, everybody has to sign in, also on the server itself.

## Sign-in needs https

The server takes a password only over https, or on its own computer. The browser says how the page was opened, so this works
behind any proxy with TLS. Entra also needs the address of the console: **Users > Sign-in > Public address of the console**.

A session ends after 12 hours. After five wrong passwords an account has to wait 30 seconds, then longer each time, up to 15
minutes.

## Profiles

| Profile | May do |
| --- | --- |
| Viewer | See deployments, history and the catalog |
| Read-only admin | Also rules, jobs, server settings, audit trail and users. No passwords. |
| Technician | What a viewer sees; PC records, model queue, labels |
| Deployment manager | Applications, drivers, images, task sequences and jobs, and deleting from the catalog |
| Admin | Everything |

**Users > Profiles** shows every permission and makes profiles of your own. A changed profile counts from the next click on.
Nobody can take away the last user who can manage users.

- **See passwords** is a permission of its own. Without it rules and sequences have `[locked-1]` in place of a password. They
  can be edited all the same: the mark becomes the password again when it stays where it is.
- Whoever edits task sequences, applications or rules decides what runs with full rights on every deployed PC. Whoever
  manages users can take every right. Give these permissions only to people you would make an admin.

## Microsoft Entra ID

1. Register an application in Entra: single tenant, platform **Web**, with the redirect address that **Users > Sign-in** shows,
   such as `https://rdt.example.org/auth/entra/callback`. Create a client secret.
2. Create an app role for users for each profile you need. These values are expected, and others can be entered:
   `RDT.Viewer`, `RDT.ReadOnlyAdmin`, `RDT.Technician`, `RDT.Manager`, `RDT.Admin`.
3. Assign users or groups to these roles in the enterprise application.
4. Enter tenant ID, client ID and secret under **Users > Sign-in**, and turn on **Sign in with Microsoft**.

- Nobody gets in without one of the roles. With several, the one that allows most counts.
- Without **Add users at their first sign-in** an admin adds each user before, by their sign-in address.
- `RDT.Admin`, and every profile that manages users, only counts with **Entra may also make somebody an admin**.
- The role decides at every sign-in, unless **Keep this profile** is on for a user. A role that was taken away in Entra
  ends the session after 12 hours at the latest, and [API tokens](#api-tokens) after 30 days. To end both at once, disable
  the user here.
- The server keeps which account in Entra belongs to which user, and no token of Microsoft. Microsoft looks after the
  password and the second factor. Note when the client secret expires.
- Keep one local admin for the day Entra cannot be reached.

## My account

In the share menu: change the password, set up an authenticator app, see and end sessions.

### API tokens

A token for a script or an AI assistant works in your name. Choose what it may do and how long, at most a year. It never does
more than you, never manages users, and stops with your account. An admin sees under **Users** who has some and can remove
them; a new first password removes them as well. Tokens of somebody from Entra rest when that user did not sign in for 30
days, and are gone when a sign-in shows that the role was taken away. A token is used like `RDT_TOKEN`:

```powershell
Connect-RdtServer https://rdt.example.org -Token (Read-Host 'Token' -AsSecureString)
```

## Tokens of the server

`RDT_TOKEN` and `RDT_TECH_TOKEN` keep working for programs. Once everybody has an account, turn off **The access tokens of the
server also work in the browser** under **Users > Sign-in**. That keeps them out of the browser. Whoever knows such a token can
still use it in a program, so replace it when people knew it. `RDT_EVENT_TOKEN`, which PCs report with, has nothing to do
with users.

## Where it is

In `users.db` in the folder `RDT_STATE_DIR`, by default `C:\ProgramData\RDT\server` or `/var/lib/rdt/server`. All shares of the
server have the same users. The file has hashes of passwords, sessions and tokens; the client secret of Entra and the keys
of authenticator apps are readable in it. Only the owner and administrators can open the folder. Back it up with the server.
