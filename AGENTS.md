# Persuader Server
Zentralisierte Server zur Konfiguration der Persuader Werkzeug reihe.
Es sollen nutzer verwaltet werden können. Auch zentralisierte Umegebungsprofile pro Nutzer.
EIn Nutzer kann zum Beispiel ein Profil haben welches nur zur Projektplanung ist. Und ein Profil zur Softwareentwicklung welches zum Beispiel MCP Tools beeinhaltet und Git / Gitlab / github werkzeuge. In den Persuader Werkzeugen können mehrere Persuader Server hinterlegt sein welche bei einem eingeloggten Nutzer sich die Profile vom Persuader Server holt.
Zur Ausfallsicherheit können mehrere persuader server laufen. Diese dürfen sich nicht stören. Zu klären ist wie die Server untereinander kommunizieren um sich zu synchronisieren.

# Development
Zum entwickeln wird ein Keycloak als docker container verwendet.


