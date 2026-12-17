# Cartella Link: adds the datasets sent by Cartella to the running QGIS.


def classFactory(iface):
    from .plugin import CartellaLink

    return CartellaLink(iface)
