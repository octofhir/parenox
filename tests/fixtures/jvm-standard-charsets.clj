(ns jvm-standard-charsets
  (:import [java.io StreamTokenizer StringReader]
           [java.net URLDecoder]
           [java.nio.charset StandardCharsets]))

(defn decode-uri [^String uri]
  (URLDecoder/decode uri (.name StandardCharsets/UTF_8)))

(defn charset-names []
  [(.name StandardCharsets/US_ASCII)
   (.name StandardCharsets/ISO_8859_1)
   (.name StandardCharsets/UTF_16)
   (.name (. StandardCharsets -UTF_16BE))
   (.name java.nio.charset.StandardCharsets/UTF_16LE)])

(defn null-field []
  (.length (.-sval (StreamTokenizer. (StringReader. "")))))
