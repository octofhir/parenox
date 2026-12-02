(ns split-limit
  (:require [clojure.string :as string]))

(defn ident-split [prefix text]
  (into [prefix] (string/split text #"/" 2)))

(defn split-lines [text]
  (string/split text #"\r\n|\n|\r" -1))

(defn allowed-numeric-limits []
  [(string/split "a/b/c" #"/" 2147483647)
   (string/split "a/b/c" #"/" -2147483648)
   (string/split "a/b/c" #"/" 2.75)
   (string/split "a/b/c" #"/" 1/2)
   (string/split "a/b/c" #"/" 2M)])

(defn overflowing-limit []
  (string/split "a/b/c" #"/" 2147483648))

(defn overflowing-bigint []
  (string/split "a/b/c" #"/" -2147483649N))

(defn beyond-long []
  (string/split "a/b/c" #"/" 9223372036854775808N))

(defn caught-overflow {:t/sig '[:-> keyword?]} []
  (try
    (string/split "a/b/c" #"/" 2147483648N)
    "unreachable"
    (catch ArithmeticException _ :overflow)))

(defn unchecked-limit {:t/sig '[t/any :-> t/any]} [limit]
  (string/split "a/b/c" #"/" limit))
