# Labels for finished PCs

When a deployment succeeds, the server prints a label with the name, serial number and model of the PC. The page
**Labels** holds the printers, the templates and the last labels. It needs the [finish summary](04-WEB-UI.md#finish-summaries),
so `EventService` and `EventToken`, or a [site](sites.md) with an agent.

## Printers

| Language | For | Connected by |
| --- | --- | --- |
| ZPL | Zebra and printers that understand ZPL, 203, 300 or 600 dpi | network address or printer queue |
| Brother QL | QL-800, QL-810W, QL-820NWB and other QL models with 62 mm rolls | network address or printer queue |
| Any printer, with its Windows driver | whatever Windows prints to | printer queue |

- **Network address**: the server opens a connection to port 9100, or to the port you add (`10.20.0.50:6101`).
- **Printer queue**: a queue on the server itself. This needs a server on Windows, and the account of the server must see
  the queue: the system account sees printers installed for the computer, not those of a user.
- **Sites**: a printer without a site prints for all. `Main` is the share of this server; other names are those of the
  page **Sites**. The server must reach a printer at another site, for example through the VPN.
- For Brother choose the roll or label that is in the printer. With another one in it, the printer reports an error.
- **Print test** prints a sample.

A printer that does not answer is tried three times, and then left alone for five minutes; other printers go on. Labels that
were not printed are listed until they are, or until their summary is deleted. **Run now** of the job **Labels** prints
them, each only on the printer that lacks it. A schedule for this job does the same.

## Templates

A template has a size in millimetres and elements: text, QR code, barcode (Code 128), and lines or frames. The preview is
the picture the printer gets. Names in braces are filled in:

`{ComputerName}` `{SerialNumber}` `{AssetTag}` `{Make}` `{Model}` `{Date}` `{Time}` `{Year}` `{Site}` `{TaskSequence}`
`{OperatingSystem}` `{Profile}`

A text with a width gets smaller when it is too long, and is cut off at half its size. A QR code or barcode that is too
small to scan is named below the preview.

## Print a label again

Choose **Print label** in the menu of a row on **History** or **Monitoring**, as long as the summary is kept. Technicians
can do that too.

## Where it is kept, and the API

Templates and printers are in `Control\Labels.json`. A change can be undone.

- `GET /api/labels` - templates, printers and the last labels
- `PUT /api/labels` (admin) - `{"revision": "...", "templates": [...], "printers": [...]}`; 409 when somebody else saved since
- `POST /api/labels/preview` (admin) - `{"template": {...}, "summary": "<id>"}` returns the picture
- `POST /api/labels/print` - `{"summary": "<id>", "printer": "<id>"}`; without a printer all automatic ones of the site
- `POST /api/labels/test` (admin) - `{"printer": "<id>"}`

Letters on labels are IBM Plex Sans Condensed (SIL Open Font License).
