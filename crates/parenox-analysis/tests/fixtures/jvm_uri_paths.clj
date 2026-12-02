(ns jvm-uri-paths
  (:require [clojure.string :as string])
  (:import [java.net URI]
           [java.nio.file Path Paths]))

(defn uri-obj->filepath [uri]
  (-> uri Paths/get .toString))

(defn missing-parent [uri]
  (.toString (.getParent (Paths/get uri))))

(defn missing-provider []
  (Paths/get (URI. "parenox-unknown-provider:///")))

(defn path-text [^Path path]
  (string/replace (.toString path) "a" "b"))
