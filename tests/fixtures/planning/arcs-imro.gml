<?xml version="1.0" encoding="utf-8"?>
<!-- Zelfgemaakt leesvoorbeeld met de boogopbouw van een echt IMRO2008-plan, verzonnen gegevens, GPL-3.0-only. -->
<imro:FeatureCollectionIMRO gml:id="NL.IMRO.FEATURECOLLECTION" xmlns:imro="http://www.geonovum.nl/imro/2008/1" xmlns:gml="http://www.opengis.net/gml" xmlns:xlink="http://www.w3.org/1999/xlink">
   <imro:featureMember>
      <imro:Maatvoering gml:id="cirkel">
         <imro:identificatie>cirkel</imro:identificatie>
         <imro:naam>maximum bouwhoogte</imro:naam>
         <imro:geometrie>
            <gml:Surface srsName="urn:ogc:def:crs:EPSG::28992">
               <gml:patches>
                  <gml:PolygonPatch>
                     <gml:exterior>
                        <gml:Ring>
                           <gml:curveMember>
                              <gml:Curve>
                                 <gml:segments>
                                    <gml:Arc>
                                       <gml:posList>100011.202 400037.729 100016.202 400032.729 100021.202 400037.729</gml:posList>
                                    </gml:Arc>
                                    <gml:Arc>
                                       <gml:posList>100021.202 400037.729 100016.202 400042.729 100011.202 400037.729</gml:posList>
                                    </gml:Arc>
                                 </gml:segments>
                              </gml:Curve>
                           </gml:curveMember>
                        </gml:Ring>
                     </gml:exterior>
                  </gml:PolygonPatch>
               </gml:patches>
            </gml:Surface>
         </imro:geometrie>
      </imro:Maatvoering>
   </imro:featureMember>
   <imro:featureMember>
      <imro:Gebiedsaanduiding gml:id="segment">
         <imro:identificatie>segment</imro:identificatie>
         <imro:naam>veiligheidszone</imro:naam>
         <imro:geometrie>
            <gml:Surface srsName="urn:ogc:def:crs:EPSG::28992">
               <gml:patches>
                  <gml:PolygonPatch>
                     <gml:exterior>
                        <gml:Ring>
                           <gml:curveMember>
                              <gml:Curve>
                                 <gml:segments>
                                    <gml:Arc>
                                       <gml:posList>100060 400000 100050 400010 100040 400000</gml:posList>
                                    </gml:Arc>
                                    <gml:LineStringSegment>
                                       <gml:posList>100040 400000 100050 400000 100060 400000</gml:posList>
                                    </gml:LineStringSegment>
                                 </gml:segments>
                              </gml:Curve>
                           </gml:curveMember>
                        </gml:Ring>
                     </gml:exterior>
                  </gml:PolygonPatch>
               </gml:patches>
            </gml:Surface>
         </imro:geometrie>
      </imro:Gebiedsaanduiding>
   </imro:featureMember>
   <imro:featureMember>
      <imro:Enkelbestemming gml:id="met-gat">
         <imro:identificatie>met-gat</imro:identificatie>
         <imro:naam>Agrarisch</imro:naam>
         <imro:bestemmingshoofdgroep>agrarisch</imro:bestemmingshoofdgroep>
         <imro:geometrie>
            <gml:Surface srsName="urn:ogc:def:crs:EPSG::28992">
               <gml:patches>
                  <gml:PolygonPatch>
                     <gml:exterior>
                        <gml:LinearRing>
                           <gml:posList>100000 400000 100030 400000 100030 400030 100000 400030 100000 400000</gml:posList>
                        </gml:LinearRing>
                     </gml:exterior>
                     <gml:interior>
                        <gml:Ring>
                           <gml:curveMember>
                              <gml:Curve>
                                 <gml:segments>
                                    <gml:LineStringSegment>
                                       <gml:posList>100010 400010 100020 400010</gml:posList>
                                    </gml:LineStringSegment>
                                    <gml:Arc>
                                       <gml:posList>100020 400010 100023 400015 100020 400020</gml:posList>
                                    </gml:Arc>
                                    <gml:LineStringSegment>
                                       <gml:posList>100020 400020 100010 400020 100010 400010</gml:posList>
                                    </gml:LineStringSegment>
                                 </gml:segments>
                              </gml:Curve>
                           </gml:curveMember>
                        </gml:Ring>
                     </gml:interior>
                  </gml:PolygonPatch>
               </gml:patches>
            </gml:Surface>
         </imro:geometrie>
      </imro:Enkelbestemming>
   </imro:featureMember>
</imro:FeatureCollectionIMRO>
