import os, struct, sqlite3, math, numpy as np, shapefile, tifffile, sys
d = sys.argv[1]; os.makedirs(d, exist_ok=True); os.chdir(d)
# Shapefile, ED50 UTM 33N ESRI WKT, cp1252 attributes
w = shapefile.Writer("Pozzi_Basilicata", shapeType=shapefile.POINT, encoding="cp1252")
w.field("NOME","C",40); w.field("PROF_M","N",10,1); w.field("ANNO","N",4,0); w.field("COMUNE","C",30)
for i,(n,c) in enumerate([("Monte Alpi 1","Viggiano"),("Cerro Falcone 2","Marsicovetere"),("Tempa Rossa 3","Corleto Perticara"),("Pozzo Città 4","Potenza")]):
    w.point(570000+i*1500, 4460000+i*900); w.record(n, 2500.5+i*100, 1990+i, c)
w.close()
open("Pozzi_Basilicata.prj","w").write('PROJCS["ED_1950_UTM_Zone_33N",GEOGCS["GCS_European_1950",DATUM["D_European_1950",SPHEROID["International_1924",6378388.0,297.0]],PRIMEM["Greenwich",0.0],UNIT["Degree",0.0174532925199433]],PROJECTION["Transverse_Mercator"],PARAMETER["False_Easting",500000.0],PARAMETER["False_Northing",0.0],PARAMETER["Central_Meridian",15.0],PARAMETER["Scale_Factor",0.9996],PARAMETER["Latitude_Of_Origin",0.0],UNIT["Meter",1.0]]')
open("Pozzi_Basilicata.cpg","w").write("1252")
open("Pozzi_Basilicata.shp.xml","w").write("<metadata/>")
# Polygon shapefile without prj
w = shapefile.Writer("concessioni", shapeType=shapefile.POLYGON)
w.field("ID","N",5,0)
import math
for k,(cx,cy,r) in enumerate([(565000,4458000,7000),(582000,4466000,5000),(574000,4447000,4000)]):
    ring=[[cx+r*(1+0.25*math.sin(5*a))*math.cos(a), cy+r*(1+0.25*math.sin(5*a))*math.sin(a)] for a in [i*2*math.pi/60 for i in range(60)]]
    ring.append(ring[0]); w.poly([ring[::-1]]); w.record(k+1)
w.close()
# GeoTIFF EPSG:32633
yy, xx = np.mgrid[0:200, 0:300].astype(np.float32)
arr = 400 + 900*np.exp(-((xx-90)**2+(yy-80)**2)/2500) + 700*np.exp(-((xx-220)**2+(yy-130)**2)/1800) \
      + 60*np.sin(xx/9)*np.cos(yy/13) + 30*np.random.rand(200,300)
arr = arr.astype(np.float32); arr[:6, :] = -9999
geokeys = [1,1,0,3, 1024,0,1,1, 1025,0,1,1, 3072,0,1,32633]
tifffile.imwrite("dem_val_agri.tif", arr, compression="zlib", tile=(64,64),
  extratags=[(33550,'d',3,(25.0,25.0,0.0),False),(33922,'d',6,(0,0,0,560000.0,4470000.0,0),False),
             (34735,'H',len(geokeys),geokeys,False),(42113,'s',0,"-9999",False)])
open("dem_val_agri.tfw","w").write("25\n0\n0\n-25\n560012.5\n4469987.5\n")
open("dem_val_agri.tif.aux.xml","w").write("<PAMDataset/>")
# plain tif no geo
tifffile.imwrite("scan_mappa.tif", (np.random.rand(50,80,3)*255).astype(np.uint8))
# GeoPackage
if os.path.exists("rilievi.gpkg"): os.remove("rilievi.gpkg")
c = sqlite3.connect("rilievi.gpkg")
c.executescript("""
PRAGMA application_id=1196444487;
CREATE TABLE gpkg_spatial_ref_sys(srs_name TEXT,srs_id INTEGER PRIMARY KEY,organization TEXT,organization_coordsys_id INTEGER,definition TEXT,description TEXT);
INSERT INTO gpkg_spatial_ref_sys VALUES('WGS 84 / UTM zone 33N',32633,'EPSG',32633,'PROJCS[...]',NULL);
CREATE TABLE gpkg_contents(table_name TEXT PRIMARY KEY,data_type TEXT,identifier TEXT,description TEXT,last_change TEXT,min_x REAL,min_y REAL,max_x REAL,max_y REAL,srs_id INTEGER);
CREATE TABLE gpkg_geometry_columns(table_name TEXT,column_name TEXT,geometry_type_name TEXT,srs_id INTEGER,z INTEGER,m INTEGER);
CREATE TABLE faglie(fid INTEGER PRIMARY KEY, geom BLOB, nome TEXT, tipo TEXT, immersione REAL);
CREATE TABLE campioni(fid INTEGER PRIMARY KEY, geom BLOB, codice TEXT, litologia TEXT);
CREATE TABLE note(id INTEGER PRIMARY KEY, testo TEXT);
INSERT INTO gpkg_contents VALUES('faglie','features','faglie',NULL,NULL,555000,4440000,590000,4480000,32633);
INSERT INTO gpkg_contents VALUES('campioni','features','campioni',NULL,NULL,561000,4451000,579000,4469000,32633);
INSERT INTO gpkg_contents VALUES('note','attributes','note',NULL,NULL,NULL,NULL,NULL,NULL,0);
INSERT INTO gpkg_geometry_columns VALUES('faglie','geom','MULTILINESTRING',32633,0,0);
INSERT INTO gpkg_geometry_columns VALUES('campioni','geom','POINT',32633,0,0);
""")
import random; random.seed(3)
def gp(wkb): return b'GP\x00\x01'+struct.pack('<i',32633)+wkb
def ls(pts): return struct.pack('<BII',1,2,len(pts))+b''.join(struct.pack('<dd',*p) for p in pts)
def pt(x,y): return struct.pack('<BIdd',1,1,x,y)
for i in range(250):
    x0=555000+random.random()*35000; y0=4440000+random.random()*40000; a=math.radians(120+random.gauss(0,15)); L=1500+random.random()*5000
    pts=[(x0+t*L*math.cos(a)+random.gauss(0,80), y0+t*L*math.sin(a)+random.gauss(0,80)) for t in [j/6 for j in range(7)]]
    c.execute("INSERT INTO faglie(geom,nome,tipo,immersione) VALUES(?,?,?,?)",(gp(ls(pts)),f"Faglia {i}","diretta" if i%2 else "inversa",30+i%60))
for i in range(40): c.execute("INSERT INTO campioni(geom,codice,litologia) VALUES(?,?,?)",(gp(pt(561000+random.random()*18000,4451000+random.random()*18000)),f"C{i:03d}","calcare"))
c.execute("INSERT INTO note(testo) VALUES('rilievo 2024')"); c.commit(); c.close()
# SEG-Y with EBCDIC header
ascii_to_ebcdic = {}
import codecs
txt = "".join(f"C{l+1:2d} {('CLIENT DEMO  LINE VA-12  2D SURVEY VAL D AGRI' if l==0 else 'INLINE BYTES 189 CROSSLINE 193  CDP X 181 Y 185' if l==1 else ''):<76}" for l in range(40))
eb = txt.encode("cp037")
ns, dt, ntr = 500, 2000, 120
binh = bytearray(400)
struct.pack_into(">H", binh, 16, dt); struct.pack_into(">H", binh, 20, ns); struct.pack_into(">H", binh, 24, 5)
binh[300]=1; binh[301]=0
with open("VA-12_mig.sgy","wb") as f:
    f.write(eb); f.write(binh)
    for t in range(ntr):
        th = bytearray(240)
        struct.pack_into(">i", th, 188, 1000); struct.pack_into(">i", th, 192, 2000+t)
        struct.pack_into(">h", th, 70, -100)
        struct.pack_into(">i", th, 180, int((565000+t*12.5)*100)); struct.pack_into(">i", th, 184, int(4461000*100))
        tr = np.zeros(ns, np.float32); tt = np.arange(ns)
        for k,(t0,dip,amp) in enumerate([(80,0.3,1.0),(160,-0.2,-0.8),(250,0.5,0.9),(330,0.1,-0.6),(420,-0.4,0.7)]):
            c0 = t0 + dip*t + 8*np.sin(t/9+k)
            arg = (np.pi*0.08*(tt-c0))**2; tr += amp*(1-2*arg)*np.exp(-arg)
        tr += 0.05*np.random.randn(ns)
        f.write(th); f.write(tr.astype(">f4").tobytes())
# LAS well log (text)
open("POZZO_MA1.las","w").write("~Version\n VERS. 2.0 : CWLS LOG ASCII STANDARD\n WRAP. NO\n~Well\n STRT.M 1000.0\n STOP.M 1002.0\n~Curve\n DEPT.M\n GR.API\n RHOB.G/CC\n~A\n1000.0 85.2 2.45\n1000.5 90.1 2.47\n1001.0 88.0 2.44\n1001.5 92.3 2.50\n1002.0 95.0 2.52\n")
# LiDAR LAS header
h = bytearray(375); h[0:4]=b"LASF"; h[24]=1; h[25]=2; h[104]=1; struct.pack_into("<I",h,107,123456)
for o,v in zip([179,187,195,203,211,219],[570100.0,570000.0,4460100.0,4460000.0,820.5,640.2]): struct.pack_into("<d",h,o,v)
open("nuvola_drone.las","wb").write(h)
# CSV ; and latin1 dat
open("campioni_xrf.csv","w",encoding="utf-8").write("codice;x;y;SiO2;CaO\nC001;565000.5;4461000.2;12.3;45.1\nC002;565100.1;4461050.7;11.8;46.0\nC003;565210.9;4461120.4;13.1;44.2\n")
open("profilo_quote.dat","wb").write("# profilo topografico - località Grumento\n".encode("latin-1")+b"".join(f"  {565000+i*10:.1f}  {4461000+i*5:.1f}  {600+i*0.7:.2f}\n".encode() for i in range(300)))
open("README_dati.txt","w").write("Dati di esempio per Cartella.\nPercorso originale: \\\\fileserver\\geo\\progetti\\VA\n")
# File gdb
os.makedirs("Concessione_VA.gdb", exist_ok=True)
for i in range(1,8): open(f"Concessione_VA.gdb/a0000000{i}.gdbtable","wb").write(b"\0"*100)
os.makedirs("01_Sismica/2D", exist_ok=True); os.makedirs("02_Pozzi", exist_ok=True)
for i in range(1,13): open(f"01_Sismica/2D/line_{i}.sgy","wb").write(open("VA-12_mig.sgy","rb").read(5000))
open(".hidden_cfg","w").write("x")
print("ok")
