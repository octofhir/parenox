(ns jvm-uri-string
  (:import [java.net URI]
           [java.nio.file Path]))

(defn ^:private conform-uri [uri]
  (re-matches #"([a-z:]+//.*?)(/.*)" uri))

;; The archive branch of filename->uri from clojure-lsp.shared.
(defn archive-uri [archive child]
  (conform-uri (.toString (URI. "zipfile" "" (str archive "::" child) nil))))

(defn virtual-path-string [^Path path]
  (re-matches #".*" (.toString path)))

(defn nil-uri-receiver []
  (let [^URI uri (identity nil)]
    (.toString uri)))
