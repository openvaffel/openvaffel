# What OpenVaffel contacts

OpenVaffel, the app on your computer, keeps your apps, their data and your
settings on that computer. It sends something over the network only for
these:

- **The model you chose.** Building or changing an app sends your
  description, the app's code and, for a change, screenshots and test
  results of the app to that model's provider, or to the model on your own
  computer (OpenVaffel's own model: its account server, below).
- **OpenVaffel's account server**, only if you use it: signing in, building
  with OpenVaffel's own model, getting apps from the Gallery, and publishing
  an app there (its code, its icon and a screenshot taken with no saved
  data, never what it saved; it shows only once it's been checked). What it keeps
  is in [server/PRIVACY.md](server/PRIVACY.md). The Gallery's list of apps
  is read from openvaffel.com.
- **Updates.** A downloaded OpenVaffel asks GitHub (api.github.com, and
  github.com for the download) once a day whether there is a new version,
  and downloads it when there is. The request says only that it comes from
  OpenVaffel and which version; it carries nothing about you or your apps.
  GitHub sees your network address, as for any download from it. Turn it
  off in OpenVaffel: click the model name under the text box to open
  Settings, then **Turn off** beside **Updates** at the bottom. **Check now** there
  asks GitHub once, at that moment, even while it's off. How updates
  work: [docs/updates.md](docs/updates.md).
- **Your apps**, once you let them: an app that has the internet
  permission reaches the addresses it asks for.

OpenVaffel sends no usage data and no crash reports.
