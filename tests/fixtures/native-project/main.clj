(ns demo.main
  (:require [demo.calculator :as math]
            [demo.base-math :as base]))

(def add (math/make-adder 2))
(prn [(add 4) (base/plus 2 4) (math/result-key) ::math/result])
